//! A list level picked by a click on its number or bullet (#4282): every item at the level is marked, and a drag of
//! the number, or of the ruler's indent markers, moves the whole level, as in Word.

use std::collections::HashSet;

use serde_json::{Map, Value};
use wordcraft_doc::Path;
use wordcraft_doc::props::NumRef;

use super::{DocLayout, Pos, StoryRef, WordApp, json};

/// How far the pointer goes, in page points, before a press on a number is a drag.
const DRAG_START: f32 = 3.0;

/// The picked level, and where the click left the caret: moving the caret drops the pick.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListLevel {
    pub(crate) num: u32,
    pub(crate) level: u8,
    at: Pos,
}

/// A press on a number, held: where it started and the level's position then.
pub(super) struct LabelDrag {
    level: ListLevel,
    page: usize,
    x: f32,
    rtl: bool,
    aligned: f32,
    indent: f32,
    /// The whole points moved so far, once the drag has started.
    by: Option<f32>,
}

/// The list and level of the paragraph at `path`, its own or its style's.
fn level_of(app: &WordApp, story: StoryRef, path: &Path) -> Option<NumRef> {
    let doc = &app.session.doc;
    let para = doc.para(story, path)?;
    para.props.numbering.or_else(|| doc.styles.resolve_para(&para.props).numbering).filter(|n| n.num != 0)
}

/// The picked level, while the caret is still where the click put it.
pub(super) fn picked(app: &WordApp) -> Option<ListLevel> {
    let l = app.canvas.list_level.as_ref()?;
    let sel = &app.session.sel;
    let here = sel.is_collapsed() && sel.focus == l.at;
    (here && level_of(app, l.at.story, &l.at.path) == Some(NumRef { num: l.num, level: l.level })).then(|| l.clone())
}

/// Drops a pick the caret has left, so coming back to the place doesn't bring it back.
pub(super) fn drop_stale(app: &mut WordApp) {
    if app.canvas.list_level.is_some() && picked(app).is_none() {
        app.canvas.list_level = None;
    }
}

/// A press at (x, y): on a number or bullet it picks the level and may become a drag. Whether it was on one.
pub(super) fn press(app: &mut WordApp, layout: &DocLayout, page: usize, (x, y): (f32, f32), story: StoryRef) -> bool {
    let Some((path, _)) = layout.label_at(page, x, y, story) else { return false };
    let Some(n) = level_of(app, story, &path) else { return false };
    let at = Pos { story, path, off: 0 };
    if app.run("caret.set", json!({"pos": serde_json::to_value(&at).unwrap_or_default()})).is_err() {
        return false;
    }
    app.session.set_page_hint(page);
    let level = ListLevel { num: n.num, level: n.level, at: app.session.sel.focus.clone() };
    let rtl = layout.para_props_at(&level.at, page).is_some_and(|rp| rp.bidi);
    app.canvas.label_drag = app.session.doc.numbering.level(n.num, n.level).map(|l| LabelDrag {
        level: level.clone(),
        page,
        x,
        rtl,
        aligned: l.indent - l.hanging,
        indent: l.indent,
        by: None,
    });
    app.canvas.list_level = Some(level);
    true
}

/// The held number is dragged to `x` on `page`: the level follows in whole points, all in one undo step.
pub(super) fn drag(app: &mut WordApp, page: usize, x: f32) {
    let Some(d) = &app.canvas.label_drag else { return };
    let dx = if d.rtl { d.x - x } else { x - d.x };
    if page != d.page || (d.by.is_none() && dx.abs() < DRAG_START) || d.by == Some(dx.round()) {
        return;
    }
    let (by, joins) = (dx.round(), d.by.is_some());
    let (level, aligned, indent) = (d.level.clone(), d.aligned + by, d.indent + by);
    if joins {
        app.session.join_next_undo();
    }
    if move_level(app, &level, json!({"alignedAt": aligned, "indentAt": indent}))
        && let Some(d) = &mut app.canvas.label_drag
    {
        d.by = Some(by);
    }
}

/// The hold ends; `undo` takes back what the drag did. Whether it had moved the level.
pub(super) fn end(app: &mut WordApp, undo: bool) -> bool {
    let moved = app.canvas.label_drag.take().is_some_and(|d| d.by.is_some());
    if moved && undo {
        app.session.undo();
    }
    moved
}

/// Runs `list.indents` on `level`; whether it could.
fn move_level(app: &mut WordApp, level: &ListLevel, mut params: Value) -> bool {
    params["num"] = json!(level.num);
    params["level"] = json!(level.level);
    app.run_keep_view("list.indents", params).is_ok()
}

/// A ruler drag's `para.indents` params, with the level picked: the left and first-line indents go to the level, and
/// what is left (the right indent) stays the paragraph's. `shown` is the left and first-line indents on the ruler.
pub(super) fn ruler_indents(app: &mut WordApp, level: &ListLevel, params: &mut Map<String, Value>, shown: (f32, f32)) {
    let mut take = |k: &str| params.remove(k).and_then(|v| v.as_f64()).map(|v| v as f32);
    let (left, first) = (take("left"), take("firstLine"));
    if left.is_some() || first.is_some() {
        let indent = left.unwrap_or(shown.0);
        move_level(app, level, json!({"alignedAt": indent + first.unwrap_or(shown.1), "indentAt": indent}));
    }
}

/// The numbers and bullets of every item at the picked level, by page.
pub(super) fn rects(app: &WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    let Some(l) = picked(app) else { return Vec::new() };
    let doc = &app.session.doc;
    let Some(list) = doc.numbering.num(l.num).map(|n| n.abstract_id) else { return Vec::new() };
    // Lists sharing the definition move together.
    let nums: HashSet<u32> = doc.numbering.nums.iter().filter(|n| n.abstract_id == list).map(|n| n.id).collect();
    let story = l.at.story;
    let items = doc.para_paths(story).into_iter().filter(|p| level_of(app, story, p).is_some_and(|n| n.level == l.level && nums.contains(&n.num)));
    layout.label_rects_matching(&items.map(|p| (story, p)).collect())
}
