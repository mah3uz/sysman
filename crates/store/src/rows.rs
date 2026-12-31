use rusqlite::types::{FromSql, FromSqlResult, ValueRef};

use crate::Kind;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
}

impl From<i64> for Cell {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for Cell {
    fn from(v: f64) -> Self {
        Self::Real(v)
    }
}

impl<T: Into<Cell>> From<Option<T>> for Cell {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}

impl FromSql for Cell {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value {
            ValueRef::Null => Ok(Self::Null),
            ValueRef::Integer(v) => Ok(Self::Int(v)),
            v => f64::column_result(v).map(Self::Real),
        }
    }
}

/// Rows of one kind by (id, time), kept in few allocations as an hour holds hundreds of thousands.
#[derive(Debug, Clone, PartialEq)]
pub struct Readings {
    kind: Kind,
    keys: Vec<(i64, i64)>,
    nulls: Vec<u16>,
    bits: Vec<u64>,
}

impl Readings {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            keys: Vec::new(),
            nulls: Vec::new(),
            bits: Vec::new(),
        }
    }

    pub(crate) fn from_parts(kind: Kind, keys: Vec<(i64, i64)>, nulls: Vec<u16>, bits: Vec<u64>) -> Self {
        Self {
            kind,
            keys,
            nulls,
            bits,
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) fn width(&self) -> usize {
        self.kind.shape().columns.len()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> &[(i64, i64)] {
        &self.keys
    }

    pub fn push(&mut self, id: i64, t: i64, cells: &[Cell]) {
        assert_eq!(cells.len(), self.width());
        let mut nulls = 0;
        for (i, cell) in cells.iter().enumerate() {
            let real = !matches!(self.kind.shape().columns[i].1, crate::Column::Int);
            self.bits.push(match *cell {
                Cell::Null => {
                    nulls |= 1 << i;
                    0
                }
                Cell::Int(v) if real => (v as f64).to_bits(),
                Cell::Int(v) => v as u64,
                Cell::Real(v) if real => v.to_bits(),
                Cell::Real(v) => v as i64 as u64,
            });
        }
        self.keys.push((id, t));
        self.nulls.push(nulls);
    }

    pub(crate) fn push_at(&mut self, other: &Self, row: usize, t: i64) {
        self.keys.push((other.keys[row].0, t));
        self.nulls.push(other.nulls[row]);
        self.bits.extend_from_slice(other.row_bits(row));
    }

    pub fn push_row(&mut self, other: &Self, row: usize) {
        self.push_at(other, row, other.keys[row].1);
    }

    pub(crate) fn extend(&mut self, other: &Self) {
        self.keys.extend_from_slice(&other.keys);
        self.nulls.extend_from_slice(&other.nulls);
        self.bits.extend_from_slice(&other.bits);
    }

    pub(crate) fn retain(&mut self, from: i64, to: i64) {
        if self.keys.iter().all(|k| k.1 >= from && k.1 < to) {
            return;
        }
        let mut kept = Self::new(self.kind);
        for i in 0..self.len() {
            if self.keys[i].1 >= from && self.keys[i].1 < to {
                kept.push_row(self, i);
            }
        }
        *self = kept;
    }

    fn row_bits(&self, row: usize) -> &[u64] {
        let w = self.width();
        &self.bits[row * w..(row + 1) * w]
    }

    pub(crate) fn bits(&self, row: usize, column: usize) -> Option<u64> {
        (self.nulls[row] & 1 << column == 0).then(|| self.bits[row * self.width() + column])
    }

    pub fn real(&self, row: usize, column: usize) -> Option<f64> {
        let int = matches!(self.kind.shape().columns[column].1, crate::Column::Int);
        self.bits(row, column)
            .map(|b| if int { b as i64 as f64 } else { f64::from_bits(b) })
    }

    pub fn int(&self, row: usize, column: usize) -> Option<i64> {
        debug_assert_eq!(self.kind.shape().columns[column].1, crate::Column::Int);
        self.bits(row, column).map(|b| b as i64)
    }

    pub(crate) fn range_of(&self, id: i64) -> std::ops::Range<usize> {
        let from = self.keys.partition_point(|k| k.0 < id);
        from..from + self.keys[from..].partition_point(|k| k.0 == id)
    }

    fn add(&mut self, other: &Self, row: usize) {
        use crate::minute::{AVG, COUNT, MAX, MIN};
        let last = self.len() - 1;
        let get = |rows: &Self, row, column| rows.real(row, column).unwrap_or_default();
        let (n, m) = (get(self, last, COUNT), get(other, row, COUNT));
        let avg = (get(self, last, AVG) * n + get(other, row, AVG) * m) / (n + m);
        let min = get(self, last, MIN).min(get(other, row, MIN));
        let max = get(self, last, MAX).max(get(other, row, MAX));
        let at = last * self.width();
        self.bits[at + COUNT] = (n as i64 + m as i64) as u64;
        self.bits[at + MAX] = max.to_bits();
        self.bits[at + MIN] = min.to_bits();
        self.bits[at + AVG] = avg.to_bits();
    }
}

/// Sorted by (id, time), each once: a later row replaces an earlier one, or adds to it where `Shape::adds`.
pub fn merge(rows: Readings) -> Readings {
    if rows.keys.is_sorted_by(|a, b| a < b) {
        return rows;
    }
    let mut order: Vec<u32> = (0..rows.len() as u32).collect();
    order.sort_by_key(|&i| rows.keys[i as usize]);
    let mut out = Readings::new(rows.kind);
    for &i in &order {
        let i = i as usize;
        if out.keys.last() != Some(&rows.keys[i]) {
            out.push_row(&rows, i);
        } else if rows.kind.shape().adds {
            out.add(&rows, i);
        } else {
            let at = out.bits.len() - rows.width();
            out.bits.truncate(at);
            out.bits.extend_from_slice(rows.row_bits(i));
            *out.nulls.last_mut().expect("a row was pushed") = rows.nulls[i];
        }
    }
    out
}
