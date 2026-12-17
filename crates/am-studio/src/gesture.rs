//! What the held mouse button is doing to the timeline: running the playhead,
//! or moving, trimming and restacking layers.
//!
//! A drag starts from the project as it was when the button went down and
//! rewrites it from there on every move, so nothing adds up between events and
//! the whole drag is one step to undo.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use am_core::scene::{Layer, Scene};
use am_import::edit;
use gpui::{Bounds, Pixels, Point};

use crate::{arrange, history, state_of, ui, Player};

/// How near, in window pixels, an edge has to come to catch.
const REACH: f32 = 8.0;
/// A press that wobbles this little is still a click.
const SLACK: f32 = 4.0;

/// Which part of a layer was taken hold of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Grip {
    /// The bar: sideways moves it in time, up or down in the stack.
    Bar,
    /// The bar's front end.
    Start,
    /// The bar's back end.
    End,
    /// The layer's row: up or down only.
    Row,
}

pub(crate) struct Hold {
    grip: Grip,
    id: u32,
    /// What moves with it.
    ids: Vec<u32>,
    from: Point<Pixels>,
    xml: String,
    before: history::State,
    span: (i64, i64),
    /// Times an edge can catch on.
    points: Vec<i64>,
    moved: bool,
    /// The drag went up or down, so it is changing places.
    pub(crate) restacking: bool,
    /// Where it would land: beside this layer, above it or below.
    pub(crate) over: Option<(u32, bool)>,
    /// The time an edge has caught on.
    pub(crate) caught: Option<i64>,
    /// A plain click on one of several selected layers picks just that one.
    narrow: bool,
}

pub(crate) enum Gesture {
    /// The playhead follows the pointer; the time it has caught on, if any.
    Scrub(Option<i64>),
    Hold(Box<Hold>),
}

/// Where the timeline was last painted.
#[derive(Clone, Default)]
pub(crate) struct Track {
    /// The ruler's time area: what turns a horizontal position into a time.
    pub(crate) ruler: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// The column of rows, scrolled as it is on screen.
    pub(crate) rows: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

/// The marker nearest `ms`, if one is within `reach` milliseconds.
fn nearest_mark(ms: f64, marks: &[f64], reach: f64) -> Option<i64> {
    marks
        .iter()
        .copied()
        .filter(|m| (m - ms).abs() <= reach)
        .min_by(|a, b| (a - ms).abs().total_cmp(&(b - ms).abs()))
        .map(|m| m.round() as i64)
}

/// The change to a drag of `by` that puts one of `edges` exactly on one of
/// `points`, if any is within `reach`: (the new `by`, the point caught).
fn catch(edges: &[i64], by: i64, points: &[i64], reach: i64) -> Option<(i64, i64)> {
    edges
        .iter()
        .flat_map(|&edge| points.iter().map(move |&point| (point - edge, point)))
        .filter(|(to, _)| (to - by).abs() <= reach)
        .min_by_key(|(to, _)| (to - by).abs())
}

/// The group each layer sits in; the scene's own layers sit in none.
fn homes(layers: &[Layer]) -> Vec<(u32, Option<u32>)> {
    fn walk(layers: &[Layer], home: Option<u32>, out: &mut Vec<(u32, Option<u32>)>) {
        for layer in layers {
            out.push((layer.id, home));
            walk(&layer.children, Some(layer.id), out);
        }
    }
    let mut out = Vec::new();
    walk(layers, None, &mut out);
    out
}

fn home_of(homes: &[(u32, Option<u32>)], id: u32) -> Option<u32> {
    homes.iter().find(|(l, _)| *l == id).and_then(|(_, h)| *h)
}

/// The layer to put `held` beside when the pointer is over `over`: that one, or
/// the group around it that shares a home with `held`.
fn neighbour(homes: &[(u32, Option<u32>)], held: u32, over: u32) -> Option<u32> {
    let home = home_of(homes, held);
    let mut at = Some(over);
    while let Some(id) = at {
        if home_of(homes, id) == home {
            return Some(id);
        }
        at = home_of(homes, id);
    }
    None
}

impl Player {
    fn time_at(&self, x: Pixels) -> Option<f64> {
        let area = (*self.track.ruler.borrow())?;
        let width = f32::from(area.size.width);
        (width > 0.0).then(|| {
            let frac = (f32::from(x - area.origin.x) / width).clamp(0.0, 1.0);
            frac as f64 * self.duration_ms()
        })
    }

    /// Runs the playhead to the pointer, catching on a marker, the start or the
    /// end when one is within reach. Returns the time it caught on.
    fn scrub_to(&mut self, at: Point<Pixels>) -> Option<i64> {
        let ms = self.time_at(at.x)?;
        self.playing = false;
        let width = (*self.track.ruler.borrow())
            .map_or(0.0, |area| f64::from(f32::from(area.size.width)));
        let reach = if width > 0.0 {
            f64::from(REACH) * self.duration_ms() / width
        } else {
            0.0
        };
        let marks = self
            .loaded
            .as_ref()
            .map(|l| l.scene.bookmarks.clone())
            .unwrap_or_default();
        let caught = nearest_mark(ms, &marks, reach);
        self.playhead_ms = caught.map_or(ms, |m| m as f64);
        caught
    }

    pub(crate) fn begin_scrub(&mut self, at: Point<Pixels>) {
        let caught = self.scrub_to(at);
        self.gesture = Some(Gesture::Scrub(caught));
    }

    /// A press on a layer's bar, one of its ends, or its row.
    pub(crate) fn begin_hold(&mut self, grip: Grip, id: u32, at: Point<Pixels>, shift: bool) {
        let several = self.selection().len() > 1;
        let mut narrow = false;
        if shift {
            self.click_layer(id, true);
            if !self.is_selected(id) {
                return;
            }
        } else if !self.is_selected(id) {
            self.click_layer(id, false);
        } else {
            self.mark = None;
            narrow = several;
        }
        self.commit(false);
        let Some(loaded) = &self.loaded else { return };
        let Ok(xml) = Self::xml_now(loaded) else {
            return;
        };
        let scene: &Scene = &loaded.scene;
        let all = scene.all_layers();
        let Some(layer) = all.iter().find(|l| l.id == id) else {
            return;
        };
        let ids = match grip {
            Grip::Start | Grip::End => vec![id],
            Grip::Bar | Grip::Row => {
                let mut ids = arrange::movers(scene, &self.selection());
                if !ids.contains(&id) {
                    ids = vec![id];
                }
                ids
            }
        };
        let mut points = vec![0, scene.total_time_ms, self.playhead_ms.round() as i64];
        points.extend(scene.bookmarks.iter().map(|&b| b.round() as i64));
        for other in ui::flatten(&scene.layers).into_iter().map(|(_, l)| l) {
            if !ids.contains(&other.id) {
                points.extend([other.start_time, other.end_time]);
            }
        }
        self.gesture = Some(Gesture::Hold(Box::new(Hold {
            grip,
            id,
            ids,
            from: at,
            xml,
            before: state_of(loaded),
            span: (layer.start_time, layer.end_time),
            points,
            moved: false,
            restacking: grip == Grip::Row,
            over: None,
            caught: None,
            narrow,
        })));
    }

    /// The pointer moved with the button held.
    pub(crate) fn gesture_to(&mut self, at: Point<Pixels>) {
        let mut hold = match self.gesture.take() {
            None => return,
            Some(Gesture::Scrub(_)) => {
                let caught = self.scrub_to(at);
                self.gesture = Some(Gesture::Scrub(caught));
                return;
            }
            Some(Gesture::Hold(hold)) => hold,
        };
        let by = (
            f32::from(at.x - hold.from.x),
            f32::from(at.y - hold.from.y),
        );
        if !hold.moved && (by.0.abs() > SLACK || by.1.abs() > SLACK) {
            hold.moved = true;
            hold.restacking = hold.grip == Grip::Row
                || (hold.grip == Grip::Bar && by.1.abs() > by.0.abs());
            self.playing = false;
        }
        if hold.moved {
            if hold.restacking {
                hold.over = self.landing(&hold, at);
            } else {
                self.retime(&mut hold, by.0);
            }
        }
        self.gesture = Some(Gesture::Hold(hold));
    }

    fn landing(&self, hold: &Hold, at: Point<Pixels>) -> Option<(u32, bool)> {
        let area = (*self.track.rows.borrow())?;
        let scene = &self.loaded.as_ref()?.scene;
        let rows = ui::flatten(&scene.layers);
        let y = f32::from(at.y - area.origin.y) / ui::timeline::ROW;
        let index = (y.max(0.0) as usize).min(rows.len().checked_sub(1)?);
        let over = rows[index].1.id;
        let homes = homes(&scene.layers);
        let beside = neighbour(&homes, hold.id, over)?;
        if hold.ids.contains(&beside) {
            return None;
        }
        let above = beside == over && y - (index as f32) < 0.5;
        Some((beside, above))
    }

    /// Rewrites the held layers' times for a drag of `dx` window pixels.
    fn retime(&mut self, hold: &mut Hold, dx: f32) {
        let Some(area) = *self.track.ruler.borrow() else {
            return;
        };
        let width = f32::from(area.size.width);
        let total = self.duration_ms();
        if width <= 0.0 || total <= 0.0 {
            return;
        }
        let per_pixel = total / width as f64;
        let frame = 1000.0 / self.loaded.as_ref().map_or(30.0, |l| l.scene.fps.max(1.0)) as f64;
        let by = (dx as f64 * per_pixel / frame).round() * frame;
        let by = by.round() as i64;
        let reach = (REACH as f64 * per_pixel).round() as i64;
        let (start, end) = hold.span;
        let edges: &[i64] = match hold.grip {
            Grip::Start => &[start],
            Grip::End => &[end],
            Grip::Bar | Grip::Row => &[start, end],
        };
        let caught = catch(edges, by, &hold.points, reach);
        let mut by = caught.map_or(by, |(to, _)| to);
        hold.caught = caught.map(|(_, point)| point);

        let shortest = frame.round() as i64;
        let next = match hold.grip {
            Grip::Start => {
                by = by.clamp(-start, (end - start - shortest).max(0));
                edit::trim_layer(&hold.xml, hold.id, start + by, end)
            }
            Grip::End => {
                by = by.max(shortest - (end - start));
                edit::trim_layer(&hold.xml, hold.id, start, end + by)
            }
            Grip::Bar | Grip::Row => {
                // Nothing goes before the start, and the held layer stays
                // where it can still be seen.
                by = by.min(total as i64 - shortest - start).max(-start);
                edit::shift_layers(&hold.xml, &hold.ids, by)
            }
        };
        // A clamp can pull an edge back off the point it had caught.
        if caught.is_some_and(|(to, _)| to != by) {
            hold.caught = None;
        }
        match next.and_then(|xml| self.adopt(xml)) {
            Ok(()) => {
                if let Some(loaded) = &self.loaded {
                    self.preview
                        .show(Arc::new(loaded.scene.clone()), loaded.media.clone());
                }
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// The button came up.
    pub(crate) fn end_gesture(&mut self) {
        let Some(Gesture::Hold(hold)) = self.gesture.take() else {
            return;
        };
        if !hold.moved {
            if hold.narrow {
                self.select(hold.id);
            }
            return;
        }
        if hold.restacking {
            let Some((target, above)) = hold.over else {
                return;
            };
            let homes = self
                .loaded
                .as_ref()
                .map(|l| homes(&l.scene.layers))
                .unwrap_or_default();
            let home = home_of(&homes, hold.id);
            let ids: Vec<u32> = hold
                .ids
                .iter()
                .copied()
                .filter(|&id| home_of(&homes, id) == home)
                .collect();
            if self
                .restructure(|xml| {
                    edit::restack_layers(xml, &ids, target, above).map(|x| (x, ()))
                })
                .is_some()
            {
                self.commit(false);
            }
            return;
        }
        let unchanged = self.loaded.as_ref().is_some_and(|l| {
            l.scene == *hold.before.scene
        });
        if unchanged {
            self.put_back(&hold.before);
            return;
        }
        self.notice = Some(match hold.grip {
            Grip::Start | Grip::End => "trimmed".into(),
            _ if hold.ids.len() == 1 => "moved 1 layer".into(),
            _ => format!("moved {} layers", hold.ids.len()),
        });
        self.commit(false);
    }

    /// Escape: drop what is held and leave the project as it was.
    pub(crate) fn cancel_gesture(&mut self) {
        if let Some(Gesture::Hold(hold)) = self.gesture.take() {
            if hold.moved && !hold.restacking {
                self.put_back(&hold.before);
            }
        }
    }

    /// Back to exactly the state a drag started from, so that it leaves no
    /// step behind to undo.
    fn put_back(&mut self, before: &history::State) {
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        loaded.scene = (*before.scene).clone();
        loaded.xml = before.xml.clone();
        loaded.pastes = before.pastes.clone();
        self.preview.show(before.scene.clone(), before.media.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_edge_catches_on_the_nearest_point_in_reach() {
        let points = [0, 1000, 2500];
        // The layer runs 400..900; dragged by 580, its front is 20 short of 1000.
        assert_eq!(catch(&[400, 900], 580, &points, 30), Some((600, 1000)));
        // Its back is nearer to catching than its front.
        assert_eq!(catch(&[400, 900], 95, &points, 30), Some((100, 1000)));
        assert_eq!(catch(&[400, 900], 300, &points, 30), None);
    }

    #[test]
    fn a_layer_lands_beside_its_own_siblings() {
        let scene = am_import::parse_scene(
            r#"<scene width="10" height="10" totalTime="100">
                <shape id="1" startTime="0" endTime="100"/>
                <group id="2" startTime="0" endTime="100">
                  <shape id="3" startTime="0" endTime="100"/>
                  <shape id="4" startTime="0" endTime="100"/>
                </group>
            </scene>"#,
        )
        .expect("parses");
        let homes = homes(&scene.layers);
        // Over a layer inside a group, an outside layer goes beside the group.
        assert_eq!(neighbour(&homes, 1, 3), Some(2));
        assert_eq!(neighbour(&homes, 3, 4), Some(4));
        // And one inside the group cannot leave it.
        assert_eq!(neighbour(&homes, 3, 1), None);
    }

    #[test]
    fn the_playhead_catches_the_nearest_marker_within_reach() {
        let marks = [500.0, 620.0, 2000.0];
        assert_eq!(nearest_mark(590.0, &marks, 40.0), Some(620));
        assert_eq!(nearest_mark(560.0, &marks, 40.0), None);
        assert_eq!(nearest_mark(1990.0, &marks, 40.0), Some(2000));
        assert_eq!(nearest_mark(100.0, &[], 40.0), None);
    }
}
