use std::cell::RefCell;

use anyhow::{Context, Result, bail, ensure};
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe::{self, CParameter};

use crate::{Column, Kind, Readings};

const FORMAT: u8 = 1;
const LEVEL: i32 = 3;
const LARGEST: u64 = 64 * 1024 * 1024;
/// Several times what the largest write or block holds; a small forged block could name a thousand times more.
const MOST_ROWS: usize = 1 << 20;

const EMPTY: u8 = 0;
const WHOLE: u8 = 1;
const XOR: u8 = 2;
const NEAR: u8 = 3;
const NEAR_EXACT: u8 = 4;
const FORMS: u8 = 7;
const SCALE_SHIFT: u8 = 3;
const SCALES: u8 = 7;
const SAME: u8 = 0x40;
const GAPS: u8 = 0x80;
const MOST_DECIMALS: u8 = 6;

thread_local! {
    static PACK: RefCell<Option<Compressor<'static>>> = const { RefCell::new(None) };
    static UNPACK: RefCell<Option<Decompressor<'static>>> = const { RefCell::new(None) };
}

fn pack(payload: &[u8]) -> Result<Vec<u8>> {
    PACK.with_borrow_mut(|slot| {
        if slot.is_none() {
            let mut new = Compressor::new(LEVEL)?;
            new.set_parameter(CParameter::ChecksumFlag(true))?;
            *slot = Some(new);
        }
        let mut out = slot.as_mut().expect("set above").compress(payload)?;
        out.insert(0, FORMAT);
        Ok(out)
    })
}

fn unpack(block: &[u8]) -> Result<Vec<u8>> {
    let (&format, frame) = block.split_first().context("empty block")?;
    ensure!(format == FORMAT, "block of an unknown format {format}");
    let size = zstd_safe::get_frame_content_size(frame).ok().flatten();
    let size = size.filter(|n| *n <= LARGEST).context("block without a usable size")?;
    UNPACK.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(Decompressor::new()?);
        }
        Ok(slot.as_mut().expect("set above").decompress(frame, size as usize)?)
    })
}

fn put(out: &mut Vec<u8>, mut n: u64) {
    while n > 127 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_signed(out: &mut Vec<u8>, n: i64) {
    put(out, (n << 1 ^ n >> 63) as u64);
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).context("block ends early")?;
        self.0 = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn number(&mut self) -> Result<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        bail!("number too long in a block");
    }

    fn signed(&mut self) -> Result<i64> {
        let n = self.number()?;
        Ok((n >> 1) as i64 ^ -((n & 1) as i64))
    }
}

fn unit(scale: u8) -> f64 {
    10f64.powi(i32::from(scale))
}

fn whole(v: f64, unit: f64) -> i64 {
    (v * unit).round() as i64
}

fn is_whole(v: f64, unit: f64) -> bool {
    let n = whole(v, unit);
    n.unsigned_abs() < 1 << 53 && (n as f64 / unit).to_bits() == v.to_bits()
}

fn decimals(values: &[f64]) -> Option<u8> {
    let mut scale = 0;
    for v in values {
        while !is_whole(*v, unit(scale)) {
            scale += 1;
            if scale > MOST_DECIMALS {
                return None;
            }
        }
    }
    values.iter().all(|v| is_whole(*v, unit(scale))).then_some(scale)
}

struct Span<'a> {
    rows: &'a Readings,
    from: usize,
    len: usize,
}

impl Span<'_> {
    fn present(&self, column: usize) -> impl Iterator<Item = usize> + '_ {
        (self.from..self.from + self.len).filter(move |&r| self.rows.bits(r, column).is_some())
    }
}

/// Both sides work out an average from its sum this way, so what is left over is the same bits everywhere.
fn average(sum: i64, unit: f64, count: i64) -> f64 {
    sum as f64 / unit / count as f64
}

fn encode_column(out: &mut Vec<u8>, span: &Span, column: usize) {
    let rows = span.rows;
    let present: Vec<usize> = span.present(column).collect();
    let tag = out.len();
    out.push(EMPTY);
    if present.len() < span.len {
        out[tag] |= GAPS;
        let mut mask = vec![0u8; span.len.div_ceil(8)];
        for r in &present {
            mask[(r - span.from) / 8] |= 1 << ((r - span.from) % 8);
        }
        out.extend(mask);
    }
    let bits: Vec<u64> = present
        .iter()
        .map(|&r| rows.bits(r, column).expect("present"))
        .collect();
    let Some(&first) = bits.first() else { return };
    let same = bits.iter().all(|b| *b == first);
    if same {
        out[tag] |= SAME;
    }
    let distinct = if same { &bits[..1] } else { &bits[..] };

    let kind = rows.kind().shape().columns[column].1;
    let values: Vec<f64> = match kind {
        Column::Int => Vec::new(),
        _ => distinct.iter().map(|b| f64::from_bits(*b)).collect(),
    };
    let wholes: Option<(u8, Vec<i64>)> = match kind {
        Column::Int => Some((0, distinct.iter().map(|b| *b as i64).collect())),
        _ => decimals(&values).map(|s| (s, values.iter().map(|v| whole(*v, unit(s))).collect())),
    };
    let nearness = match kind {
        Column::Below(max) => Some((Some(max), None)),
        Column::Mean { count, max } => Some((max, Some(count))),
        _ => None,
    };
    if !same && let Some((max, count)) = nearness {
        let at = out.len();
        if let Some((form, scale)) = encode_near(out, rows, &present, column, max, count) {
            out[tag] |= form | scale << SCALE_SHIFT;
            return;
        }
        out.truncate(at);
    }
    if let Some((scale, wholes)) = wholes {
        out[tag] |= WHOLE | scale << SCALE_SHIFT;
        let mut last = 0i64;
        for n in wholes {
            put_signed(out, n.wrapping_sub(last));
            last = n;
        }
        return;
    }
    out[tag] |= XOR;
    let mut last = 0;
    let changes: Vec<[u8; 8]> = distinct
        .iter()
        .map(|b| (b ^ std::mem::replace(&mut last, *b)).to_le_bytes())
        .collect();
    for i in 0..8 {
        out.extend(changes.iter().map(|c| c[i]));
    }
}

fn encode_near(
    out: &mut Vec<u8>,
    rows: &Readings,
    present: &[usize],
    column: usize,
    max: Option<usize>,
    count: Option<usize>,
) -> Option<(u8, u8)> {
    let at = out.len();
    let limits: Vec<f64> = match max {
        Some(max) => present.iter().map(|&r| rows.real(r, max)).collect::<Option<_>>()?,
        None => Vec::new(),
    };
    let scale = decimals(&limits)?;
    let unit = unit(scale);
    let mut left = Vec::with_capacity(present.len());
    let mut last = 0i64;
    for (i, &r) in present.iter().enumerate() {
        let n = match count {
            Some(count) => rows.int(r, count)?,
            None => 1,
        };
        let v = f64::from_bits(rows.bits(r, column)?);
        let sum = whole(v * n as f64, unit);
        let limit = limits.get(i).map_or(last, |m| whole(*m, unit).wrapping_mul(n));
        put_signed(out, limit.wrapping_sub(sum));
        last = sum;
        left.push((v.to_bits() as i64).wrapping_sub(average(sum, unit, n).to_bits() as i64));
    }
    let exact = left.iter().any(|n| *n != 0);
    if exact {
        for n in left {
            put_signed(out, n);
        }
    }
    (out.len() - at < present.len() * 8).then_some((if exact { NEAR_EXACT } else { NEAR }, scale))
}

pub fn encode(rows: &Readings) -> Result<Vec<u8>> {
    let keys = rows.keys();
    ensure!(
        keys.is_sorted_by(|a, b| a < b),
        "rows to pack are out of order or repeated"
    );
    ensure!(keys.len() <= MOST_ROWS, "more rows than a block may have");
    let mut spans: Vec<(i64, Span)> = Vec::new();
    for (i, (id, _)) in keys.iter().enumerate() {
        match spans.last_mut() {
            Some((last, span)) if last == id => span.len += 1,
            _ => spans.push((*id, Span { rows, from: i, len: 1 })),
        }
    }
    let mut out = vec![rows.kind().number()];
    put(&mut out, spans.len() as u64);
    let mut last = 0i64;
    for (id, span) in &spans {
        put_signed(&mut out, id.wrapping_sub(last));
        put(&mut out, span.len as u64);
        last = *id;
    }
    for (_, span) in &spans {
        let (mut t, mut step) = (0i64, 0i64);
        for (_, now) in &keys[span.from..span.from + span.len] {
            let next = now.wrapping_sub(t);
            put_signed(&mut out, next.wrapping_sub(step));
            step = if t == 0 { 0 } else { next };
            t = *now;
        }
    }
    for column in 0..rows.width() {
        for (_, span) in &spans {
            encode_column(&mut out, span, column);
        }
    }
    pack(&out)
}

/// An id, its first row and how many it has.
type IdRows = (i64, usize, usize);

fn spans(bytes: &mut Bytes, most: usize) -> Result<(Vec<IdRows>, usize)> {
    let ids = bytes.number()? as usize;
    // each id and each row takes at least a byte, which bounds what is set aside for them
    ensure!(ids <= most, "block with too many ids");
    let mut spans = Vec::with_capacity(ids);
    let (mut last, mut total) = (0i64, 0usize);
    for i in 0..ids {
        let id = last.wrapping_add(bytes.signed()?);
        ensure!(i == 0 || id > last, "ids out of order in a block");
        let len = bytes.number()? as usize;
        ensure!(len > 0 && len <= most, "block with too many rows");
        spans.push((id, total, len));
        total += len;
        ensure!(total <= most.min(MOST_ROWS), "block with too many rows");
        last = id;
    }
    Ok((spans, total))
}

/// The ids in a block and how many rows each has, without unpacking those.
pub(crate) fn ids(kind: Kind, block: &[u8]) -> Result<Vec<(i64, usize)>> {
    let payload = unpack(block)?;
    let mut bytes = Bytes(&payload);
    ensure!(bytes.byte()? == kind.number(), "block of another kind");
    let (spans, _) = spans(&mut bytes, payload.len())?;
    Ok(spans.into_iter().map(|(id, _, rows)| (id, rows)).collect())
}

pub fn decode(kind: Kind, block: &[u8]) -> Result<Readings> {
    let payload = unpack(block)?;
    let mut bytes = Bytes(&payload);
    ensure!(bytes.byte()? == kind.number(), "block of another kind");
    let (spans, total) = spans(&mut bytes, payload.len())?;
    let width = kind.shape().columns.len();
    let mut keys = Vec::with_capacity(total);
    for (id, _, len) in &spans {
        let (mut t, mut step) = (0i64, 0i64);
        for i in 0..*len {
            let next = step.wrapping_add(bytes.signed()?);
            let now = t.wrapping_add(next);
            ensure!(i == 0 || now > t, "times out of order in a block");
            step = if t == 0 { 0 } else { next };
            t = now;
            keys.push((*id, t));
        }
    }
    let mut nulls = vec![0u16; total];
    let mut bits = vec![0u64; total * width];
    for column in 0..width {
        for &(_, from, len) in &spans {
            decode_column(&mut bytes, kind, column, from, len, &mut nulls, &mut bits)?;
        }
    }
    ensure!(bytes.0.is_empty(), "bytes left over in a block");
    Ok(Readings::from_parts(kind, keys, nulls, bits))
}

fn decode_column(
    bytes: &mut Bytes,
    kind: Kind,
    column: usize,
    from: usize,
    len: usize,
    nulls: &mut [u16],
    bits: &mut [u64],
) -> Result<()> {
    let columns = kind.shape().columns;
    let width = columns.len();
    let tag = bytes.byte()?;
    let mut present: Vec<usize> = Vec::with_capacity(len);
    if tag & GAPS != 0 {
        let mask = bytes.take(len.div_ceil(8))?;
        for i in 0..len {
            if mask[i / 8] & 1 << (i % 8) != 0 {
                present.push(from + i);
            } else {
                nulls[from + i] |= 1 << column;
            }
        }
    } else {
        present.extend(from..from + len);
    }
    let form = tag & FORMS;
    ensure!((form == EMPTY) == present.is_empty(), "column without its values");
    if form == EMPTY {
        return Ok(());
    }
    let unit = unit(tag >> SCALE_SHIFT & SCALES);
    let real = columns[column].1 != Column::Int;
    let same = tag & SAME != 0;
    let distinct = if same { &present[..1] } else { &present[..] };
    match form {
        WHOLE => {
            let mut last = 0i64;
            for r in distinct {
                last = last.wrapping_add(bytes.signed()?);
                bits[r * width + column] = if real {
                    (last as f64 / unit).to_bits()
                } else {
                    last as u64
                };
            }
        }
        XOR => {
            let n = distinct.len();
            let planes = bytes.take(n * 8)?;
            let mut last = 0;
            for (i, r) in distinct.iter().enumerate() {
                last ^= u64::from_le_bytes(std::array::from_fn(|p| planes[p * n + i]));
                bits[r * width + column] = last;
            }
        }
        NEAR | NEAR_EXACT => {
            let (max, count) = match columns[column].1 {
                Column::Below(max) => (Some(max), None),
                Column::Mean { count, max } => (max, Some(count)),
                _ => bail!("column in a form it cannot have"),
            };
            let mut last = 0i64;
            for r in distinct {
                let n = count.map_or(1, |c| bits[r * width + c] as i64);
                let limit = match max {
                    Some(m) if columns[m].1 == Column::Int => {
                        whole(bits[r * width + m] as i64 as f64, unit).wrapping_mul(n)
                    }
                    Some(m) => whole(f64::from_bits(bits[r * width + m]), unit).wrapping_mul(n),
                    None => last,
                };
                last = limit.wrapping_sub(bytes.signed()?);
                bits[r * width + column] = average(last, unit, n).to_bits();
            }
            if form == NEAR_EXACT {
                for r in distinct {
                    let b = &mut bits[r * width + column];
                    *b = (*b as i64).wrapping_add(bytes.signed()?) as u64;
                }
            }
        }
        _ => bail!("column in an unknown form"),
    }
    if same {
        for r in &present[1..] {
            bits[r * width + column] = bits[present[0] * width + column];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
