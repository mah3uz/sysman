use super::*;
use crate::Cell;

pub struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.roll() % n
    }
}

const ALL: [Kind; 6] = [
    Kind::Points,
    Kind::Minute,
    Kind::Quarter,
    Kind::ProcPoints,
    Kind::ProcMinute,
    Kind::Alive,
];

fn odd_real(dice: &mut Dice) -> f64 {
    let odd = [
        f64::NAN,
        f64::from_bits(0xfff8_0000_0000_1234),
        f64::INFINITY,
        f64::NEG_INFINITY,
        -0.0,
        f64::MIN_POSITIVE / 3.0,
        f64::MAX,
        9_007_199_254_740_993.0,
        1e300,
        0.1 + 0.2,
    ];
    match dice.below(8) {
        0 => odd[dice.below(odd.len() as u64) as usize],
        1 => f64::from_bits(dice.roll()),
        2 => dice.roll() as f64,
        _ => (dice.below(2_000_000) as f64 - 1e6) / 10f64.powi(dice.below(8) as i32),
    }
}

fn odd_int(dice: &mut Dice) -> i64 {
    match dice.below(6) {
        0 => [i64::MIN, i64::MAX, -1, 0][dice.below(4) as usize],
        1 => dice.roll() as i64,
        _ => dice.below(100_000) as i64,
    }
}

fn anything(kind: Kind, dice: &mut Dice) -> Readings {
    let mut rows = Readings::new(kind);
    let mut id = dice.below(1000) as i64;
    for _ in 0..1 + dice.below(5) {
        let mut t = dice.below(4_000_000_000) as i64 - 1000;
        let (gaps, tame) = (dice.below(4) == 0, dice.below(2) == 0);
        for _ in 0..1 + dice.below(80) {
            let count = 1 + dice.below(31) as i64;
            let max = dice.below(1_000_000) as f64 / 100.0;
            let cells: Vec<Cell> = kind
                .shape()
                .columns
                .iter()
                .map(|(name, column)| match column {
                    _ if gaps && dice.below(3) == 0 => Cell::Null,
                    Column::Int if tame && *name == "count" => Cell::Int(count),
                    Column::Int => Cell::Int(odd_int(dice)),
                    Column::Real if tame => Cell::Real(max),
                    Column::Below(_) if tame => Cell::Real(max - dice.below(1000) as f64 / 100.0),
                    Column::Mean { .. } if tame => Cell::Real((max * 7.0 + dice.below(9999) as f64) / count as f64),
                    _ => Cell::Real(odd_real(dice)),
                })
                .collect();
            rows.push(id, t, &cells);
            t += [2, 2, 2, 5, 3600, 1 + dice.below(100_000) as i64][dice.below(6) as usize];
        }
        id += 1 + dice.below(40) as i64;
    }
    rows
}

fn same(a: &Readings, b: &Readings) -> bool {
    let bits = |r: &Readings| -> Vec<Option<u64>> {
        (0..r.len())
            .flat_map(|i| (0..r.width()).map(move |c| (i, c)))
            .map(|(i, c)| r.bits(i, c))
            .collect()
    };
    a.kind() == b.kind() && a.keys() == b.keys() && bits(a) == bits(b)
}

#[test]
fn every_value_comes_back_bit_for_bit() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    for round in 0..3000 {
        let kind = ALL[round % ALL.len()];
        let rows = anything(kind, &mut dice);
        let back = decode(kind, &encode(&rows).unwrap()).unwrap();
        assert!(
            same(&rows, &back),
            "round {round}, {kind:?}: history may not change by being packed"
        );
    }
}

#[test]
fn averages_of_decimals_are_exact_and_small() {
    let mut dice = Dice(7);
    let mut rows = Readings::new(Kind::Minute);
    for i in 0..360 {
        let readings: Vec<f64> = (0..12).map(|_| (400 + dice.below(60)) as f64 / 10.0).collect();
        let max = readings.iter().copied().fold(f64::MIN, f64::max);
        let min = readings.iter().copied().fold(f64::MAX, f64::min);
        let avg = readings.iter().sum::<f64>() / 12.0;
        rows.push(1, i * 60, &[12.into(), max.into(), min.into(), avg.into()]);
    }
    let block = encode(&rows).unwrap();
    assert!(same(&rows, &decode(Kind::Minute, &block).unwrap()));
    assert!(
        block.len() < 360 * 5,
        "{} bytes: an average stored as it is takes 7 a row alone",
        block.len()
    );
}

#[test]
fn a_damaged_or_cut_block_is_an_error_and_never_other_numbers() {
    let mut dice = Dice(3);
    for kind in ALL {
        let rows = anything(kind, &mut dice);
        let good = encode(&rows).unwrap();
        for len in 0..good.len() {
            assert!(decode(kind, &good[..len]).is_err(), "{kind:?} cut to {len} bytes");
        }
        for _ in 0..400 {
            let mut bad = good.clone();
            let at = dice.below(bad.len() as u64) as usize;
            bad[at] ^= 1 << dice.below(8);
            if let Ok(back) = decode(kind, &bad) {
                assert!(same(&rows, &back), "{kind:?}: a changed bit gave other numbers");
            }
        }
        let mut more = good.clone();
        more.extend([0, 1, 2]);
        assert!(decode(kind, &more).is_err());
    }
}

#[test]
fn a_payload_that_makes_no_sense_is_refused_without_running_out_of_memory() {
    let mut dice = Dice(11);
    for round in 0..20_000 {
        let kind = ALL[round % ALL.len()];
        let mut payload: Vec<u8> = vec![kind.number()];
        payload.extend((0..dice.below(60)).map(|_| dice.roll() as u8));
        let _ = decode(kind, &pack(&payload).unwrap());
    }
    let mut huge = vec![Kind::Points.number(), 1, 2];
    put(&mut huge, u64::MAX);
    assert!(decode(Kind::Points, &pack(&huge).unwrap()).is_err());

    // a valid block of one id, a second between its rows and the same value in each
    let block = |rows: usize| {
        let mut payload = vec![Kind::Points.number(), 1, 2];
        put(&mut payload, rows as u64);
        payload.extend([2, 2]);
        payload.resize(payload.len() + rows - 2, 0);
        payload.extend([WHOLE | SAME, 2]);
        pack(&payload).unwrap()
    };
    assert_eq!(decode(Kind::Points, &block(1000)).unwrap().len(), 1000);
    let bomb = block((1 << 20) + 1);
    let error = decode(Kind::Points, &bomb).unwrap_err().to_string();
    assert!(error.contains("too many rows"), "{} bytes: {error}", bomb.len());
    assert!(ids(Kind::Points, &bomb).is_err());
    let mut rows = Readings::new(Kind::Points);
    for t in 0..=(1i64 << 20) {
        rows.push(1, t, &[0.5.into()]);
    }
    assert!(encode(&rows).is_err(), "what is written can always be read");
}

#[test]
fn a_block_of_a_later_format_or_of_another_kind_is_refused() {
    let mut rows = Readings::new(Kind::Minute);
    rows.push(1, 60, &[1.into(), 2.0.into(), 2.0.into(), 2.0.into()]);
    let mut block = encode(&rows).unwrap();
    assert!(decode(Kind::Quarter, &block).is_err());
    block[0] = FORMAT + 1;
    let error = decode(Kind::Minute, &block).unwrap_err().to_string();
    assert!(error.contains("unknown format"), "{error}");
}

#[test]
fn rows_out_of_order_or_twice_are_not_packed() {
    let mut rows = Readings::new(Kind::Points);
    rows.push(1, 60, &[2.0.into()]);
    rows.push(1, 60, &[3.0.into()]);
    assert!(encode(&rows).is_err());
    assert_eq!(crate::merge(rows).real(0, 0), Some(3.0), "the later reading stands");
}
