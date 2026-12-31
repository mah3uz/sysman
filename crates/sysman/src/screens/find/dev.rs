use std::time::Duration;

use gpui::Context;

use super::Find;
use super::model::{STARTS, What};
use crate::data::find_files::Cross;

/// `SYSMAN_DEV_FIND` holds `name=value` pairs with `;` between: `name`, `text`, `inside`, `folder`, `start`, `row`, `cross`.
pub(super) fn begin(find: &mut Find, cx: &mut Context<Find>) {
    let Ok(spec) = std::env::var("SYSMAN_DEV_FIND") else {
        return;
    };
    let mut row = None;
    for (key, value) in spec.split(';').filter_map(|pair| pair.split_once('=')) {
        let form = &mut find.form;
        match key {
            "name" => form.name = value.into(),
            "text" => (form.what, form.text) = (What::Text, value.into()),
            "inside" => form.inside = value.into(),
            "folder" => form.folder = value.into(),
            "cross" => form.cross = Cross::All,
            "row" => row = value.parse().ok(),
            "start" => {
                if let Some(start) = value.parse().ok().and_then(|i: usize| STARTS.get(i)) {
                    find.begin(start, cx);
                }
            }
            _ => {}
        }
    }
    if find.shown.is_none() {
        find.start(cx);
    }
    if let Some(row) = row {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |this, cx| choose(this, row, cx)).ok();
        })
        .detach();
    }
}

fn choose(find: &mut Find, row: usize, cx: &mut Context<Find>) {
    match find.form.what {
        What::Text => find.choose(Some(row), cx),
        What::Files => (0..=row).for_each(|_| find.files.step(1, cx)),
    }
}
