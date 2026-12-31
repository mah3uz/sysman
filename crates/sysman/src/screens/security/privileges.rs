use super::list::Col;

const ALL_RIGHTS: f32 = 830.;

pub fn rights_cols(room: f32) -> Vec<Col> {
    let mut cols = vec![Col::Who, Col::As, Col::Command, Col::Result];
    if room >= ALL_RIGHTS {
        cols.extend([Col::Terminal, Col::Through]);
    }
    cols.extend([Col::Count, Col::Last]);
    cols
}

pub fn account_cols(room: f32) -> Vec<Col> {
    let mut cols = vec![Col::Account, Col::Change, Col::Group, Col::By];
    if room >= ALL_RIGHTS {
        cols.push(Col::Through);
    }
    cols.push(Col::Last);
    cols
}
