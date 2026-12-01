//! ⌘F in a merge request: find text in the Overview or the Changes tab.
//!
//! The tab's lists only build the rows in view, so the search runs over
//! what the rows show (diff lines, comments, the description), not over
//! what's drawn. Code (diff lines, code blocks in comments) is drawn with
//! every match marked, the selected one in orange. Markdown can't mark a
//! part of its text, so the comment or description holding the selected
//! match gets an orange ring instead.
//!
//! ⌘G / Return go to the next match, ⇧⌘G / ⇧Return to the previous one,
//! Esc closes the bar.

#[allow(unused_imports)]
use crate::style::px;
use crate::{Section, changes::Row, style::*, view::GitLabView};
use gpui::{prelude::*, *};
use gpui_component::input::{self, Input, InputEvent, InputState};
use std::ops::Range;

const MATCH_BG: u32 = 0xfacc15;
const MATCH_FG: u32 = 0x000000;
const CURRENT_BG: u32 = 0xf97316;
const CURRENT_FG: u32 = 0xffffff;

/// One match: in which tab, which row of its list, which side of a side by
/// side row (0 inline), and where in that row's text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub section: Section,
    pub row: usize,
    pub side: u8,
    pub start: usize,
    /// How far into its row's text it is (0 to 1), to find it in a tall row.
    pub at: f32,
    /// Drawn marked in the code (else the row gets a ring).
    pub inline: bool,
}

/// What the hits were found in: a change of any of it searches again.
#[derive(Clone, PartialEq)]
struct Searched {
    needle: String,
    section: Section,
    review: usize,
    rows: usize,
    contents: usize,
    parallel: bool,
    entries: usize,
}

pub struct Find {
    pub input: Entity<InputState>,
    pub open: bool,
    pub hits: Vec<Hit>,
    pub current: Option<usize>,
    /// The rows changed (folded, expanded…) since the last search.
    pub stale: bool,
    /// Scrolled to a row not drawn yet: once it's measured, scroll within
    /// it to the match (a long line wrapped many times, say).
    pub reveal_pending: bool,
    searched: Option<Searched>,
}

impl Find {
    pub fn new(window: &mut Window, cx: &mut Context<GitLabView>) -> Find {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in merge request"));
        cx.subscribe(
            &input,
            |v: &mut GitLabView, _, ev: &InputEvent, cx| match ev {
                InputEvent::Change => v.refresh_find(true, cx),
                InputEvent::PressEnter { secondary: false } => v.find_step(true, cx),
                _ => {}
            },
        )
        .detach();
        Find {
            input,
            open: false,
            hits: vec![],
            current: None,
            stale: false,
            reveal_pending: false,
            searched: None,
        }
    }

    /// The search, lowercased, while the bar's open with something typed.
    pub fn needle(&self) -> Option<&str> {
        self.searched
            .as_ref()
            .map(|s| s.needle.as_str())
            .filter(|n| self.open && !n.is_empty())
    }

    fn current_hit(&self) -> Option<&Hit> {
        self.hits.get(self.current?)
    }

    /// Whether the selected match is this one, drawn in code.
    fn is_current(&self, section: Section, row: usize, side: u8, start: usize) -> bool {
        self.current_hit().is_some_and(|h| {
            h.inline && h.section == section && h.row == row && h.side == side && h.start == start
        })
    }
}

/// Where `needle` (lowercase) is in `hay`, ignoring ASCII case. Lowering
/// only ASCII keeps byte offsets, and a match starts where a char does.
pub fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return vec![];
    }
    let low = hay.to_ascii_lowercase();
    let mut out = vec![];
    let mut at = 0;
    while let Some(i) = low[at..].find(needle) {
        out.push(at + i);
        at += i + needle.len();
    }
    out
}

/// `hl` with `range` drawn in `bg` and `fg`.
fn mark(
    hl: Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    bg: u32,
    fg: u32,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut hl = crate::discussion::overlay(hl, range.clone(), rgb(bg).into());
    for (r, s) in &mut hl {
        if range.start <= r.start && r.end <= range.end {
            s.color = Some(rgb(fg).into());
        }
    }
    hl
}

impl GitLabView {
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = true;
        let input = self.find.input.clone();
        input.update(cx, |i, cx| i.focus(window, cx));
        // Typing replaces the last search.
        window.dispatch_action(Box::new(input::SelectAll), cx);
        self.refresh_find(true, cx);
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = false;
        self.find.hits.clear();
        self.find.current = None;
        self.find.searched = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub(crate) fn find_focused(&self, window: &Window, cx: &App) -> bool {
        self.find.open && self.find.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Search again if what's searched changed. `typed`: the search itself
    /// changed, so select the first match from the top of the view down.
    pub(crate) fn refresh_find(&mut self, typed: bool, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        let needle = self.find.input.read(cx).value().to_ascii_lowercase();
        let section = self.loc.section;
        let shown = self.shown();
        let review = self.review.ready().cloned();
        let searched = Searched {
            needle: needle.clone(),
            section,
            review: match section {
                Section::Changes => shown
                    .as_ref()
                    .map_or(0, |r| std::rc::Rc::as_ptr(r) as usize),
                _ => review
                    .as_ref()
                    .map_or(0, |r| std::rc::Rc::as_ptr(r) as usize),
            },
            rows: self.rows.len(),
            contents: self
                .contents
                .values()
                .filter(|c| c.ready().is_some())
                .count(),
            parallel: self.loc.parallel,
            entries: match (section, &review) {
                (Section::Overview, Some(r)) => self.activity_texts(r).len(),
                _ => 0,
            },
        };
        if !typed && !self.find.stale && self.find.searched.as_ref() == Some(&searched) {
            return;
        }
        let typed = typed
            || self
                .find
                .searched
                .as_ref()
                .is_none_or(|s| s.needle != needle);
        self.find.stale = false;
        self.find.searched = Some(searched);
        let old = self.find.current_hit().copied();
        let mut hits = vec![];
        let mut push = |row: usize, side: u8, text: &str, inline: bool| {
            for start in find_all(text, &needle) {
                hits.push(Hit {
                    section,
                    row,
                    side,
                    start,
                    at: start as f32 / text.len().max(1) as f32,
                    inline,
                });
            }
        };
        match section {
            Section::Changes => {
                if let Some(r) = &shown {
                    for (ix, row) in self.rows.iter().enumerate() {
                        match *row {
                            Row::Line(f, h, l) => {
                                push(ix, 0, &r.files[f].body().hunks()[h].lines[l].text, true)
                            }
                            Row::Pair(f, h, l, rt) => {
                                let lines = &r.files[f].body().hunks()[h].lines;
                                if let Some(l) = l {
                                    push(ix, 0, &lines[l].text, true);
                                }
                                if let Some(rt) = rt {
                                    push(ix, 1, &lines[rt].text, true);
                                }
                            }
                            Row::Context(f, new, _) => {
                                let text = self.contents.get(&f).and_then(|t| t.ready());
                                if let Some(t) = text.and_then(|t| t.lines.get(new as usize - 1)) {
                                    // Side by side it's drawn on both sides: counted once.
                                    push(ix, u8::from(self.loc.parallel), t, true);
                                }
                            }
                            Row::Thread(f, t) => {
                                for n in &r.files[f].threads[t].2.notes {
                                    push(ix, 0, &n.body, false);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Section::Overview => {
                if let Some(r) = &review {
                    push(0, 0, &r.mr.title, false);
                    push(0, 0, r.mr.description.as_deref().unwrap_or_default(), false);
                    for (i, texts) in self.activity_texts(r).iter().enumerate() {
                        for t in texts {
                            push(i + 1, 0, t, false);
                        }
                    }
                }
            }
            _ => {}
        }
        self.find.hits = hits;
        self.find.current = if self.find.hits.is_empty() {
            None
        } else if typed {
            // The first match from the top of the view down.
            let top = self
                .find_list(section)
                .map_or(0, |l| l.logical_scroll_top().item_ix);
            Some(
                self.find
                    .hits
                    .iter()
                    .position(|h| h.row >= top)
                    .unwrap_or(0),
            )
        } else {
            // The rows moved: keep the same match if it's still there.
            old.and_then(|o| self.find.hits.iter().position(|h| *h == o))
                .or(self.find.current)
                .map(|i| i.min(self.find.hits.len() - 1))
        };
        if typed {
            self.reveal_find();
            cx.notify();
        }
    }

    /// The next (`forward`) or previous match, wrapping around.
    pub(crate) fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        self.refresh_find(false, cx);
        let n = self.find.hits.len();
        if n == 0 {
            return;
        }
        self.find.current = Some(match self.find.current {
            None => 0,
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
        });
        self.reveal_find();
        cx.notify();
    }

    fn find_list(&self, section: Section) -> Option<&ListState> {
        match section {
            Section::Changes => Some(&self.diff_list),
            Section::Overview => Some(&self.overview_list),
            _ => None,
        }
    }

    /// Scroll the selected match into view.
    fn reveal_find(&mut self) {
        let Some(h) = self.find.current_hit().copied() else {
            return;
        };
        let Some(list) = self.find_list(h.section) else {
            return;
        };
        // Drawn already: scrolled to within it, if need be.
        if self.reveal_in_row() {
            return;
        }
        // A few lines of code above it, for context. (Not by pixels: rows not
        // drawn yet have no height to scroll by.)
        let mut top = h.row;
        if h.section == Section::Changes {
            while top > 0
                && h.row - top < 4
                && matches!(
                    self.rows.get(top - 1),
                    Some(Row::Line(..) | Row::Pair(..) | Row::Context(..))
                )
            {
                top -= 1;
            }
        }
        list.scroll_to(ListOffset {
            item_ix: top,
            offset_in_item: px(0.),
        });
        self.find.reveal_pending = h.inline;
    }

    /// With the selected match's row drawn: true if the match is in view,
    /// scrolling to it first if it wasn't. False if the row isn't drawn.
    pub(crate) fn reveal_in_row(&self) -> bool {
        let Some(h) = self.find.current_hit().copied() else {
            return true;
        };
        let Some(list) = self.find_list(h.section) else {
            return true;
        };
        let Some(b) = list.bounds_for_item(h.row) else {
            return false;
        };
        let view = list.viewport_bounds();
        // The Changes tab keeps the file's header over the top of the list.
        let covered = if h.section == Section::Changes {
            px(80.) * zoom()
        } else {
            px(0.)
        };
        let line = px(24.) * zoom();
        // Code: where in the row the match is, as near as its place in the
        // text tells. A comment: its top.
        let y = if h.inline {
            b.size.height * h.at
        } else {
            px(0.)
        };
        let fits = b.size.height <= view.size.height - covered;
        let shown = if h.inline || !fits {
            b.top() + y >= view.top() + covered && b.top() + y + line <= view.bottom()
        } else {
            b.top() >= view.top() + covered && b.bottom() <= view.bottom()
        };
        if !shown {
            let lead = if h.inline {
                (view.size.height / 3.).max(covered + line)
            } else {
                covered
            };
            list.scroll_to(ListOffset {
                item_ix: h.row,
                offset_in_item: (y - lead).max(px(0.)),
            });
            // Rows above it, for the context the offset couldn't give.
            if y < lead {
                list.scroll_by(-(lead - y));
            }
        }
        true
    }

    /// The find marks for a line of code `text` drawn on `side` of the
    /// Changes tab's row `row` (None: code elsewhere, a comment's, say).
    pub(crate) fn find_marks(
        &self,
        text: &str,
        at: Option<(usize, u8)>,
        mut hl: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(needle) = self.find.needle() else {
            return hl;
        };
        for start in find_all(text, needle) {
            let current = at.is_some_and(|(row, side)| {
                self.find.is_current(Section::Changes, row, side, start)
            });
            let (bg, fg) = if current {
                (CURRENT_BG, CURRENT_FG)
            } else {
                (MATCH_BG, MATCH_FG)
            };
            hl = mark(hl, start..start + needle.len(), bg, fg);
        }
        hl
    }

    /// Row `row` of `section`'s list, ringed if it holds the selected match
    /// and that isn't marked in code.
    pub(crate) fn find_ring(&self, section: Section, row: usize, el: AnyElement) -> AnyElement {
        let ringed = self
            .find
            .current_hit()
            .is_some_and(|h| !h.inline && h.section == section && h.row == row);
        if !ringed || !self.find.open {
            return el;
        }
        div()
            .relative()
            .child(el)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(8.))
                    .border_2()
                    .border_color(rgb(CURRENT_BG)),
            )
            .into_any_element()
    }

    /// The bar, above the merge request's page while it's open.
    pub(crate) fn find_bar(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.find.open || !self.in_mr() {
            return None;
        }
        let searchable = matches!(self.loc.section, Section::Overview | Section::Changes);
        let typed = self.find.needle().is_some();
        let counter = match (searchable, self.find.current) {
            (false, _) => "Overview and Changes only".to_string(),
            (true, _) if !typed => String::new(),
            (true, Some(i)) => format!("{}/{}", i + 1, self.find.hits.len()),
            (true, None) => "No results".to_string(),
        };
        let button = |id: &'static str, name: &'static str, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(24.))
                .flex_none()
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(ca(0x89888d66)))
                .child(app_icon(name, 16., c(TEXT)))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |v, _, window, cx| match name {
                    "chevron-up" => v.find_step(false, cx),
                    "chevron-down" => v.find_step(true, cx),
                    _ => v.close_find(window, cx),
                }))
        };
        Some(
            div()
                .id("gl-find")
                .flex()
                .items_center()
                .gap_1()
                .px_4()
                .py_1()
                .border_b_1()
                .border_color(c(RAISED))
                .bg(c(BG))
                .on_action(cx.listener(|v, _: &input::Escape, window, cx| v.close_find(window, cx)))
                // ⇧Return: the previous match.
                .capture_key_down(cx.listener(|v, ev: &KeyDownEvent, _, cx| {
                    let m = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "enter" && m.shift && !m.platform && !m.control {
                        v.find_step(false, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div().w(px(320.)).flex_none().child(
                        Input::new(&self.find.input)
                            .prefix(app_icon("search", 14., c(MUTED)))
                            .cleanable(true),
                    ),
                )
                .child(
                    div()
                        .px_2()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(c(MUTED))
                        .child(counter),
                )
                .child(button("gl-find-prev", "chevron-up", cx))
                .child(button("gl-find-next", "chevron-down", cx))
                .child(div().flex_1())
                .child(button("gl-find-close", "x", cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{MATCH_BG, MATCH_FG, find_all, mark};
    use gpui::rgb;

    #[test]
    fn finds_ignoring_case() {
        assert_eq!(find_all("Foo foo FOO", "foo"), vec![0, 4, 8]);
        assert_eq!(find_all("aaaa", "aa"), vec![0, 2]);
        assert_eq!(find_all("abc", ""), Vec::<usize>::new());
    }

    #[test]
    fn offsets_are_bytes_of_the_text() {
        let text = "Žalias Foo ž";
        let hits = find_all(text, "foo");
        assert_eq!(hits, vec![8]);
        assert_eq!(&text[8..11], "Foo");
    }

    #[test]
    fn marks_color_the_match() {
        let hl = mark(vec![], 2..5, MATCH_BG, MATCH_FG);
        assert_eq!(hl.len(), 1);
        assert_eq!(hl[0].0, 2..5);
        assert_eq!(hl[0].1.color, Some(rgb(MATCH_FG).into()));
    }
}
