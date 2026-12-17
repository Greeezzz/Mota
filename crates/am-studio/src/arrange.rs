//! Selecting several layers and doing things to all of them: moving, scaling,
//! hiding, deleting, copying and pasting.
//!
//! Each of these rewrites the project's XML (see `am_import::edit`) and reads
//! the scene back from it, so what is on screen is what gets saved.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use am_core::scene::{Layer, Scene};
use am_import::edit::{self, LayerClip, Style};
use am_import::save::{build_project, current_xml, PackedFile};
use am_import::{parse_scene, ImportError};
use gpui::{Pixels, Point};

use crate::{missing_fonts_in, mime_of, slots, swaps_of, ui, Loaded, Player};

/// Layers picked up with Ctrl+C.
pub(crate) struct Board {
    /// As they go back into the project they came from,
    here: LayerClip,
    /// and as they go into another: swapped-in media under its new names,
    away: LayerClip,
    /// with the files those name.
    files: Vec<PackedFile>,
    /// Which opened project they came from.
    from: u64,
    pub(crate) name: String,
}

impl Board {
    pub(crate) fn len(&self) -> usize {
        self.here.len()
    }

    pub(crate) fn offers(&self) -> Style {
        self.here.offers()
    }

    pub(crate) fn effect_count(&self) -> usize {
        self.here.effect_count()
    }
}

/// A drag on the preview that is moving the selection.
pub(crate) struct Drag {
    from: Point<Pixels>,
    /// The project as it was when the button went down; every move starts here,
    /// so nothing adds up across mouse events.
    xml: String,
    scene: Scene,
    ids: Vec<u32>,
    moved: bool,
    mode: Mode,
    /// What a move can line up with: the box being moved, as left, top, right,
    /// bottom, and the boxes of what stays put, in project pixels. The canvas's
    /// own edges and middle are added when it snaps.
    base: Option<[f32; 4]>,
    others: Vec<[f32; 4]>,
    /// Where each moved layer's middle is, in project pixels: what a scale or
    /// a turn of several layers swings about the box's middle.
    centres: Vec<(u32, [f32; 2])>,
}

/// What the pointer is over on the selection's box.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Over {
    Turn,
    Corner(usize),
    Inside,
    Nothing,
}

/// A line the move has lined up with, in project pixels: a vertical one at
/// `at` when `vertical`, else a horizontal one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Guide {
    pub vertical: bool,
    pub at: f32,
}

/// How near, in window pixels, a box has to come to a line before it holds on.
const SNAP: f32 = 6.0;

fn extent(quads: &[[[f32; 2]; 4]]) -> Option<[f32; 4]> {
    let mut it = quads.iter().flatten();
    let first = it.next()?;
    let mut b = [first[0], first[1], first[0], first[1]];
    for p in it {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    }
    Some(b)
}

/// The shift that brings one of `edges` onto one of `lines`, if one is within
/// `reach`, and the line it landed on.
fn nearest(edges: [f32; 3], lines: &[f32], reach: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for &edge in &edges {
        for &line in lines {
            let by = line - edge;
            if by.abs() <= reach && best.map_or(true, |(b, _)| by.abs() < b.abs()) {
                best = Some((by, line));
            }
        }
    }
    best
}

/// Lines a box `base` moved by `delta` snaps to, among the canvas's edges and
/// middle and the boxes in `others`. Returns the delta that lands on them and
/// the lines it landed on.
fn snapped(
    base: [f32; 4],
    others: &[[f32; 4]],
    canvas: [f32; 2],
    delta: [f32; 2],
    reach: f32,
) -> ([f32; 2], Vec<Guide>) {
    let moved = [
        base[0] + delta[0],
        base[1] + delta[1],
        base[2] + delta[0],
        base[3] + delta[1],
    ];
    let mut xs = vec![0.0, canvas[0] / 2.0, canvas[0]];
    let mut ys = vec![0.0, canvas[1] / 2.0, canvas[1]];
    for o in others {
        xs.extend([o[0], (o[0] + o[2]) / 2.0, o[2]]);
        ys.extend([o[1], (o[1] + o[3]) / 2.0, o[3]]);
    }
    let mut out = delta;
    let mut guides = Vec::new();
    if let Some((by, at)) = nearest([moved[0], (moved[0] + moved[2]) / 2.0, moved[2]], &xs, reach) {
        out[0] += by;
        guides.push(Guide { vertical: true, at });
    }
    if let Some((by, at)) = nearest([moved[1], (moved[1] + moved[3]) / 2.0, moved[3]], &ys, reach) {
        out[1] += by;
        guides.push(Guide { vertical: false, at });
    }
    (out, guides)
}

/// What a drag on the preview does to the selection.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// Slides it.
    Move,
    /// A corner of its box: bigger or smaller about the box's middle. `pivot` is
    /// that middle and `start` the pointer's first distance from it, in project
    /// pixels.
    Scale { pivot: [f32; 2], start: f32 },
    /// The handle above the box: turns it about the middle.
    Turn { pivot: [f32; 2], start: f32 },
}

/// The selection's box as it is on screen, with its handles.
pub(crate) struct Handles {
    /// The corners, top left first, in window pixels.
    pub corners: [[f32; 2]; 4],
    /// The turn handle, and where its stem leaves the box.
    pub turn: [f32; 2],
    pub stem: [f32; 2],
}

/// How near, in window pixels, the pointer has to be to take a handle.
const GRAB: f32 = 11.0;
/// How far the turn handle stands off the box.
const STEM: f32 = 30.0;

/// Every layer the list shows, with the groups it sits in and what it is
/// parented to.
fn carriers(scene: &Scene) -> HashMap<u32, Vec<u32>> {
    fn walk(layers: &[Layer], groups: &mut Vec<u32>, out: &mut HashMap<u32, Vec<u32>>) {
        for layer in layers {
            let mut above = groups.clone();
            above.extend(
                am_core::scene::parent_chain(layers, layer)
                    .iter()
                    .map(|p| p.id),
            );
            out.insert(layer.id, above);
            groups.push(layer.id);
            walk(&layer.children, groups, out);
            groups.pop();
        }
    }
    let mut out = HashMap::new();
    walk(&scene.layers, &mut Vec::new(), &mut out);
    out
}

/// The selected layers that have to be moved themselves: one carried by another
/// selected layer (its group or parent) goes with it already.
pub(crate) fn movers(scene: &Scene, selection: &[u32]) -> Vec<u32> {
    let carried = carriers(scene);
    let chosen: HashSet<u32> = selection.iter().copied().collect();
    selection
        .iter()
        .copied()
        .filter(|id| {
            carried
                .get(id)
                .is_some_and(|above| !above.iter().any(|a| chosen.contains(a)))
        })
        .collect()
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 layer".into()
    } else {
        format!("{n} layers")
    }
}

impl Player {
    pub(crate) fn is_selected(&self, id: u32) -> bool {
        self.selected == Some(id) || self.also.contains(&id)
    }

    /// The selected layers that exist, the one the inspector shows first.
    pub(crate) fn selection(&self) -> Vec<u32> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        let here: HashSet<u32> = ui::flatten(&loaded.scene.layers)
            .into_iter()
            .map(|(_, l)| l.id)
            .collect();
        self.selected
            .iter()
            .chain(&self.also)
            .copied()
            .filter(|id| here.contains(id))
            .collect()
    }

    /// Selects one layer and nothing else.
    pub(crate) fn select(&mut self, id: u32) {
        self.selected = Some(id);
        self.also.clear();
    }

    fn select_all_of(&mut self, ids: &[u32]) {
        self.selected = ids.first().copied();
        self.also = ids.iter().skip(1).copied().collect();
    }

    /// A click on a layer: alone, or with Shift added to or taken from the
    /// others.
    pub(crate) fn click_layer(&mut self, id: u32, shift: bool) {
        // Delete acts on a picked keyframe first; picking a layer lets go of it.
        self.mark = None;
        if !shift || self.selected.is_none() {
            self.select(id);
        } else if self.selected == Some(id) {
            if !self.also.is_empty() {
                self.selected = Some(self.also.remove(0));
            }
        } else if let Some(at) = self.also.iter().position(|&x| x == id) {
            self.also.remove(at);
        } else {
            self.also.extend(self.selected.replace(id));
        }
    }

    /// The circle on a row: into the selection, or out of it, the last one
    /// included.
    pub(crate) fn tick_layer(&mut self, id: u32) {
        if self.selected == Some(id) && self.also.is_empty() {
            self.mark = None;
            self.selected = None;
        } else {
            self.click_layer(id, true);
        }
    }

    /// The eye on a row: that layer alone, whatever is selected.
    pub(crate) fn set_layer_hidden(&mut self, id: u32) {
        let Some(loaded) = &self.loaded else { return };
        let Some(hidden) = loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.hidden)
        else {
            return;
        };
        self.commit(false);
        if self
            .restructure(|xml| edit::set_hidden(xml, &[id], !hidden).map(|x| (x, ())))
            .is_some()
        {
            self.commit(false);
        }
    }

    /// The selected layers again, as new ones just above, leaving what was
    /// copied alone.
    pub(crate) fn duplicate_selected(&mut self) {
        let ids = self.selection();
        if ids.is_empty() {
            return;
        }
        self.commit(false);
        let Some(put) = self.restructure(|xml| {
            let clip = edit::copy_layers(xml, &ids)?;
            edit::insert_layers(xml, &clip, ids.first().copied(), true)
        }) else {
            return;
        };
        self.select_all_of(&put);
        self.notice = Some(format!("duplicated {}", count(put.len())));
        self.commit(false);
    }

    /// Cuts the selected layers in two where the playhead is. A layer the
    /// playhead is not inside is left alone.
    pub(crate) fn split_selected(&mut self) {
        let ids = self.selection();
        let at = self.playhead_ms.round() as i64;
        let Some(loaded) = &self.loaded else { return };
        let inside: Vec<u32> = ids
            .into_iter()
            .filter(|id| {
                loaded
                    .scene
                    .all_layers()
                    .iter()
                    .any(|l| l.id == *id && l.start_time < at && at < l.end_time)
            })
            .collect();
        if inside.is_empty() {
            self.notice = Some("put the playhead inside a selected layer to split it".into());
            return;
        }
        self.commit(false);
        let Some(second) = self.restructure(|xml| {
            let mut xml = xml.to_string();
            let mut second = Vec::new();
            for &id in &inside {
                let (next, new) = edit::split_layer(&xml, id, at)?;
                xml = next;
                second.push(new);
            }
            Ok((xml, second))
        }) else {
            return;
        };
        // What follows the cut is what is picked now, as in most editors.
        self.select_all_of(&second);
        self.notice = Some(format!("split {}", count(second.len())));
        self.commit(false);
    }

    /// A beat marker at the playhead, or the one already there taken away. The
    /// timeline's drags catch on them.
    pub(crate) fn toggle_bookmark(&mut self) {
        let at = self.playhead_ms.round() as i64;
        // About two frames either side counts as the same place.
        let reach = self
            .loaded
            .as_ref()
            .map_or(60, |l| (2000.0 / l.scene.fps.max(1.0) as f64).round() as i64);
        self.commit(false);
        if let Some(added) = self
            .restructure(|xml| edit::toggle_bookmark(xml, at, reach))
        {
            self.notice = Some(if added { "marker added" } else { "marker removed" }.into());
            self.commit(false);
        }
    }

    // ------------------------------------------------------------ markers

    fn marker_reach(&self) -> i64 {
        self.loaded
            .as_ref()
            .map_or(60, |l| (2000.0 / l.scene.fps.max(1.0) as f64).round() as i64)
    }

    /// The bookmarks, by time, with the name each was given.
    pub(crate) fn markers(&self) -> Vec<(i64, String)> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        let scene = &loaded.scene;
        let mut found: Vec<(i64, String)> = scene
            .bookmarks
            .iter()
            .enumerate()
            .map(|(i, &at)| (at.round() as i64, scene.bookmark_names.get(i).cloned().unwrap_or_default()))
            .collect();
        found.sort_by_key(|(at, _)| *at);
        found
    }

    /// Moves the playhead to the next or the previous bookmark.
    pub(crate) fn jump_marker(&mut self, forward: bool) {
        let here = self.playhead_ms;
        let marks = self.markers();
        let target = if forward {
            marks.iter().find(|(at, _)| *at as f64 > here + 1.0)
        } else {
            marks.iter().rev().find(|(at, _)| (*at as f64) < here - 1.0)
        };
        match target {
            Some((at, name)) => {
                self.playing = false;
                self.playhead_ms = *at as f64;
                self.notice = Some(if name.is_empty() { "marker".into() } else { name.clone() });
            }
            None => self.notice = Some("no more markers that way".into()),
        }
    }

    /// Gives the bookmark at `at` ms a name.
    pub(crate) fn name_marker(&mut self, at: i64, name: &str) {
        if self
            .restructure(|xml| edit::name_bookmark(xml, at, 1, name))
            .is_some()
        {
            self.commit(true);
        }
    }

    pub(crate) fn delete_marker(&mut self, at: i64) {
        self.commit(false);
        if self
            .restructure(|xml| edit::toggle_bookmark(xml, at, 1))
            .is_some()
        {
            if self.marker_editing == Some(at) {
                self.marker_editing = None;
            }
            self.notice = Some("marker removed".into());
            self.commit(false);
        }
    }

    // ------------------------------------------------------------ timing

    /// The selected layers that play footage: a video, or a precomposition.
    fn footage_selected(&self) -> Vec<u32> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        let picked = self.selection();
        loaded
            .scene
            .all_layers()
            .iter()
            .filter(|l| picked.contains(&l.id))
            .filter(|l| {
                crate::mix::is_video_layer(&loaded.scene, l)
                    || matches!(l.kind, am_core::scene::LayerKind::Nested(_))
            })
            .map(|l| l.id)
            .collect()
    }

    /// Faster or slower footage, by `by` times as fast as recorded.
    pub(crate) fn speed_selected(&mut self, by: f32) {
        let ids = self.footage_selected();
        let Some(&first) = ids.first() else { return };
        let was = self
            .loaded
            .as_ref()
            .and_then(|l| l.scene.all_layers().into_iter().find(|x| x.id == first).map(|x| x.speed))
            .unwrap_or(1.0);
        let to = (((was + by) * 100.0).round() / 100.0).clamp(0.0, 16.0);
        self.commit(false);
        let Some(changed) = self.restructure(|xml| edit::set_speed(xml, &ids, to)) else {
            return;
        };
        self.notice = Some(if changed == 0 {
            "that layer has a speed curve of its own".into()
        } else if to == 0.0 {
            "frozen".into()
        } else {
            format!("speed {to:.2}x")
        });
        self.commit(true);
    }

    /// Holds the frame under the playhead for the rest of the selected video.
    pub(crate) fn freeze_selected(&mut self) {
        let ids = self.footage_selected();
        let Some(&id) = ids.first() else { return };
        let at = self.playhead_ms.round() as i64;
        self.commit(false);
        if self
            .restructure(|xml| edit::freeze_frame(xml, id, at).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some("froze the frame under the playhead".into());
            self.commit(false);
        }
    }

    /// Makes the selected layers show only where the layer below them shows,
    /// or lets them show everywhere again.
    pub(crate) fn toggle_clipping_mask(&mut self) {
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        let on = !loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| ids.contains(&l.id))
            .is_some_and(|l| l.clipping_mask);
        self.commit(false);
        if self
            .restructure(|xml| edit::set_clipping_mask(xml, &ids, on).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(
                if on { "shows only where the layer below shows" } else { "mask off" }.into(),
            );
            self.commit(false);
        }
    }

    // ---------------------------------------------------------- versions

    pub(crate) fn open_versions(&mut self) {
        self.version_list = self
            .current
            .as_ref()
            .map(|e| crate::versions::list(&e.dir))
            .unwrap_or_default();
        self.versions_open = true;
    }

    /// Keeps the project as it is now as a version.
    pub(crate) fn keep_version(&mut self, name: &str) -> bool {
        let Some(dir) = self.current.as_ref().map(|e| e.dir.clone()) else {
            self.notice = Some("open a project first".into());
            return false;
        };
        let Some(loaded) = &self.loaded else { return false };
        let kept = Self::xml_now(loaded)
            .map_err(|e| e.to_string())
            .and_then(|xml| crate::versions::keep(&dir, name, &xml).map_err(|e| e.to_string()));
        match kept {
            Ok(_) => {
                self.version_list = crate::versions::list(&dir);
                true
            }
            Err(e) => {
                self.notice = Some(format!("could not keep a version: {e}"));
                false
            }
        }
    }

    /// Puts the project back to a version. What it was a moment ago is kept
    /// first, and it is one undo step.
    pub(crate) fn restore_version(&mut self, index: usize) {
        let Some(version) = self.version_list.get(index).cloned() else {
            return;
        };
        let xml = match crate::versions::read(&version) {
            Ok(xml) => xml,
            Err(e) => {
                self.notice = Some(format!("could not read that version: {e}"));
                return;
            }
        };
        self.commit(false);
        if !self.keep_version("Before restoring") {
            return;
        }
        if self.restructure(|_| Ok((xml, ()))).is_some() {
            self.versions_open = false;
            self.notice = Some("went back to that version".into());
            self.commit(false);
        }
    }

    pub(crate) fn remove_version(&mut self, index: usize) {
        if let Some(version) = self.version_list.get(index).cloned() {
            match crate::versions::remove(&version) {
                Ok(()) => {
                    self.version_list.remove(index);
                }
                Err(e) => self.notice = Some(format!("could not remove it: {e}")),
            }
        }
    }

    /// How close the playhead has to be to a key to count as on it: a frame.
    fn key_reach(&self) -> f64 {
        self.loaded
            .as_ref()
            .map_or(33.0, |l| 1000.0 / l.scene.fps.max(1.0) as f64)
            * 0.6
    }

    /// Where a channel of the one selected layer stands at the playhead.
    pub(crate) fn key_state_of(&self, channel: edit::Channel) -> Option<edit::KeyState> {
        let loaded = self.loaded.as_ref()?;
        let id = self.only_selected()?;
        let layer = loaded.scene.all_layers().into_iter().find(|l| l.id == id)?;
        let times: Vec<f32> = {
            let x = &layer.transform;
            match channel {
                edit::Channel::Position => x.location.keyframes().iter().map(|k| k.time).collect(),
                edit::Channel::Size => x.scale.keyframes().iter().map(|k| k.time).collect(),
                edit::Channel::Turn => x.rotation.keyframes().iter().map(|k| k.time).collect(),
                edit::Channel::Opacity => x.opacity.keyframes().iter().map(|k| k.time).collect(),
            }
        };
        if times.is_empty() {
            return Some(edit::KeyState::Still);
        }
        let reach = self.key_reach();
        let on = times
            .iter()
            .any(|&t| (layer.keyframe_ms(t) - self.playhead_ms).abs() <= reach);
        Some(if on { edit::KeyState::Keyed } else { edit::KeyState::Animated })
    }

    /// The curve that leaves the key at the playhead, on the first channel of the
    /// one selected layer that has a key there.
    pub(crate) fn easing_at_playhead(&self) -> Option<am_core::Easing> {
        let loaded = self.loaded.as_ref()?;
        let id = self.only_selected()?;
        let layer = loaded.scene.all_layers().into_iter().find(|l| l.id == id)?;
        let reach = self.key_reach();
        let at = |t: f32| (layer.keyframe_ms(t) - self.playhead_ms).abs() <= reach;
        let x = &layer.transform;
        let found = |keys: Vec<(f32, am_core::Easing)>| keys.into_iter().find(|(t, _)| at(*t)).map(|k| k.1);
        found(x.location.keyframes().iter().map(|k| (k.time, k.easing.clone())).collect())
            .or_else(|| found(x.scale.keyframes().iter().map(|k| (k.time, k.easing.clone())).collect()))
            .or_else(|| found(x.rotation.keyframes().iter().map(|k| (k.time, k.easing.clone())).collect()))
            .or_else(|| found(x.opacity.keyframes().iter().map(|k| (k.time, k.easing.clone())).collect()))
    }

    /// A key at the playhead on a channel of the selected layer, or none.
    pub(crate) fn toggle_key_on(&mut self, channel: edit::Channel) {
        let Some(id) = self.only_selected() else {
            self.notice = Some("pick one layer first".into());
            return;
        };
        let (at, reach) = (self.playhead_ms, self.key_reach());
        self.commit(false);
        if let Some(put) = self.restructure(|xml| edit::toggle_key(xml, id, channel, at, reach)) {
            self.notice = Some(if put { "key added".into() } else { "key taken off".into() });
            self.commit(false);
        }
    }

    /// Steps how the motion reaches the key at the playhead through the curves.
    pub(crate) fn step_easing_selected(&mut self) {
        let Some(id) = self.only_selected() else {
            return;
        };
        let (at, reach) = (self.playhead_ms, self.key_reach());
        let all = [
            edit::Channel::Position,
            edit::Channel::Size,
            edit::Channel::Turn,
            edit::Channel::Opacity,
        ];
        self.commit(false);
        if let Some(name) = self.restructure(|xml| edit::step_easing(xml, id, &all, at, reach).map(|(x, n)| (x, n))) {
            match name {
                Some(name) => {
                    self.notice = Some(format!("curve: {name}"));
                    self.commit(false);
                }
                None => self.notice = Some("put the playhead on a key first".into()),
            }
        }
    }

    /// Puts the selected layers in one group; on a single group, takes it apart.
    pub(crate) fn group_or_ungroup(&mut self) {
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        let group_picked = match ids[..] {
            [one] => loaded
                .scene
                .all_layers()
                .into_iter()
                .any(|l| l.id == one && matches!(l.kind, am_core::scene::LayerKind::Group)),
            _ => false,
        };
        self.commit(false);
        match ids[..] {
            [] => {}
            [one] if group_picked => {
                if let Some(held) = self.restructure(|xml| edit::ungroup_layer(xml, one)) {
                    self.select_all_of(&held);
                    self.notice = Some(format!("took the group apart: {}", count(held.len())));
                    self.commit(false);
                }
            }
            [_] => self.notice = Some("pick two or more layers to group".into()),
            _ => {
                if let Some(group) = self.restructure(|xml| edit::group_layers(xml, &ids).map(|(x, g)| (x, g))) {
                    self.select(group);
                    self.notice = Some(format!("grouped {}", count(ids.len())));
                    self.commit(false);
                }
            }
        }
    }

    /// The selected text layer's letters as shapes in a group.
    pub(crate) fn text_to_shapes(&mut self) {
        let Some(id) = self.only_selected() else { return };
        let Some(loaded) = &self.loaded else { return };
        let Some(layer) = loaded.scene.all_layers().into_iter().find(|l| l.id == id) else {
            return;
        };
        let Some(pieces) = crate::raster::text_outlines(layer, self.playhead_ms) else {
            self.notice = Some("pick a text layer with words in it".into());
            return;
        };
        self.commit(false);
        if let Some(n) = self.restructure(|xml| edit::text_to_shapes(xml, id, &pieces)) {
            self.select(id);
            self.notice = Some(format!("the letters are shapes now: {n} pieces"));
            self.commit(false);
        }
    }

    /// The one selected layer's id, when exactly one is.
    fn only_selected(&self) -> Option<u32> {
        match self.selection()[..] {
            [id] => Some(id),
            _ => None,
        }
    }

    /// Puts an effect from the list on the selected layer, set as it starts.
    pub(crate) fn add_effect_to_selected(&mut self, effect: &'static crate::effect_catalog::Entry) {
        use crate::effect_catalog::Kind;
        self.effect_menu = false;
        let Some(id) = self.only_selected() else {
            self.notice = Some("pick one layer first".into());
            return;
        };
        let settings: Vec<(&str, &str, String)> = effect
            .settings
            .iter()
            .map(|s| match s.kind {
                Kind::Float => (s.id, "float", format!("{}", s.start)),
                Kind::Int => (s.id, "int", format!("{}", s.start as i64)),
                Kind::Bool => (s.id, "bool", (s.start != 0.0).to_string()),
            })
            .collect();
        self.commit(false);
        if self
            .restructure(|xml| edit::add_effect(xml, id, effect.id, &settings).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("added {}", crate::support::short_name(effect.id)));
            self.commit(false);
        }
    }

    pub(crate) fn remove_effect_at(&mut self, index: usize) {
        let Some(id) = self.only_selected() else { return };
        self.commit(false);
        if self
            .restructure(|xml| edit::remove_effect(xml, id, index).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some("took the effect off".into());
            self.commit(false);
        }
    }

    /// Moves one setting of an effect a step (`way` is -1 or 1), or flips it
    /// if it is a switch.
    pub(crate) fn nudge_effect(&mut self, index: usize, name: &str, way: f32, fine: bool) {
        use crate::effect_catalog::Kind;
        let Some(id) = self.only_selected() else { return };
        let Some(loaded) = &self.loaded else { return };
        let Some(effect) = loaded
            .scene
            .all_layers()
            .into_iter()
            .find(|l| l.id == id)
            .and_then(|l| l.effects.get(index))
        else {
            return;
        };
        let kind = crate::effect_catalog::find(&effect.id)
            .and_then(|e| e.settings.iter().find(|s| s.id == name))
            .map_or(Kind::Float, |s| s.kind);
        let now = effect.float_at(name, 0.0).unwrap_or(0.0);
        let (ty, value) = match kind {
            Kind::Bool => ("bool", (now == 0.0).to_string()),
            Kind::Int => ("int", format!("{}", (now + way).round() as i64)),
            Kind::Float => {
                let step = if now.abs() <= 1.0 { 0.1 } else { 1.0 } * if fine { 0.1 } else { 1.0 };
                let next = ((now + way * step) * 1000.0).round() / 1000.0;
                ("float", format!("{next}"))
            }
        };
        if self
            .restructure(|xml| edit::set_effect_value(xml, id, index, name, ty, &value).map(|x| (x, ())))
            .is_some()
        {
            self.commit(true);
        }
    }

    /// Steps the selected layer through the layers it could be parented to
    /// (and none), staying where it is on the canvas.
    pub(crate) fn cycle_parent(&mut self, way: f32) {
        let Some(loaded) = &self.loaded else { return };
        let ids = self.selection();
        let [id] = ids[..] else { return };
        let choices = edit::parent_choices(&loaded.scene, id);
        let now = loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| l.id == id)
            .and_then(|l| l.parent);
        let mut ring: Vec<Option<u32>> = vec![None];
        ring.extend(choices.iter().map(|&c| Some(c)));
        let at = ring.iter().position(|&p| p == now).unwrap_or(0) as i64;
        let next = ring[(at + if way < 0.0 { -1 } else { 1 }).rem_euclid(ring.len() as i64) as usize];
        if next == now {
            self.notice = Some("there is no other layer to go under".into());
            return;
        }
        if self
            .restructure(|xml| edit::set_parent(xml, id, next).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(match next {
                Some(p) => format!("under layer {p}"),
                None => "not under any layer".into(),
            });
            self.commit(true);
        }
    }

    /// Louder or quieter, by `by` of the recorded level.
    pub(crate) fn volume_selected(&mut self, by: f32) {
        let Some(loaded) = &self.loaded else { return };
        let ids: Vec<u32> = loaded
            .scene
            .all_layers()
            .iter()
            .filter(|l| self.selection().contains(&l.id) && crate::mix::is_video_layer(&loaded.scene, l))
            .map(|l| l.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let was = loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| l.id == ids[0])
            .map_or(1.0, |l| l.volume);
        let to = ((was + by) * 100.0).round() / 100.0;
        if self
            .restructure(|xml| edit::set_sound(xml, &ids, Some(to), None).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("volume {:.0}%", to.clamp(0.0, 2.0) * 100.0));
            self.commit(true);
        }
    }

    /// Leaves the sound of the selected video layers out, or puts it back.
    pub(crate) fn toggle_mute(&mut self) {
        let Some(loaded) = &self.loaded else { return };
        let picked = self.selection();
        let layers: Vec<&am_core::scene::Layer> = loaded
            .scene
            .all_layers()
            .into_iter()
            .filter(|l| picked.contains(&l.id) && crate::mix::is_video_layer(&loaded.scene, l))
            .collect();
        if layers.is_empty() {
            return;
        }
        let mute = !layers.iter().all(|l| l.muted);
        let ids: Vec<u32> = layers.iter().map(|l| l.id).collect();
        self.commit(false);
        if self
            .restructure(|xml| edit::set_sound(xml, &ids, None, Some(mute)).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(if mute { "muted" } else { "sound on" }.into());
            self.commit(false);
        }
    }

    /// Rewrites the selected layers, leaving those another of them carries.
    fn change_selected(
        &mut self,
        said: &str,
        change: impl FnOnce(&str, &Scene, &[u32]) -> Result<String, ImportError>,
    ) {
        if self.drag.is_some() {
            return;
        }
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        let ids = movers(&loaded.scene, &ids);
        if ids.is_empty() {
            return;
        }
        let scene = loaded.scene.clone();
        if self
            .restructure(|xml| change(xml, &scene, &ids).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("{said} {}", count(ids.len())));
            // A run of presses undoes as one.
            self.commit(true);
        }
    }

    /// Moves the selection by so many project pixels, as seen on screen.
    pub(crate) fn nudge_selected(&mut self, x: f32, y: f32) {
        let at = self.playhead_ms;
        let key = self.autokey.then_some(at);
        self.change_selected("moved", |xml, scene, ids| {
            let moves: Vec<(u32, [f32; 2])> = ids
                .iter()
                .filter_map(|&id| {
                    crate::raster::local_delta(scene, id, at, [x, y]).map(|by| (id, by))
                })
                .collect();
            edit::offset_layers_at(xml, &moves, key)
        });
    }

    pub(crate) fn turn_selected(&mut self, degrees: f32) {
        let key = self.autokey.then_some(self.playhead_ms);
        self.change_selected("turned", |xml, _, ids| edit::turn_layers_at(xml, ids, degrees, key));
    }

    pub(crate) fn fade_selected(&mut self, by: f32) {
        let key = self.autokey.then_some(self.playhead_ms);
        self.change_selected("faded", |xml, _, ids| edit::fade_layers_at(xml, ids, by, key));
    }

    /// Gives every selected layer that has a flat colour this one.
    pub(crate) fn color_selected(&mut self, value: &str) {
        let Some(colour) = am_core::keyframe::Color::from_hex(value) else {
            return;
        };
        for id in self.selection() {
            let flat = self.loaded.as_ref().is_some_and(|l| {
                l.scene
                    .all_layers()
                    .iter()
                    .any(|l| l.id == id && matches!(l.fill, am_core::scene::Fill::Color(_)))
            });
            if flat {
                self.set_fill_color(id, colour);
            }
        }
    }

    /// The project's XML with every edit so far in it.
    pub(crate) fn xml_now(loaded: &Loaded) -> Result<String, ImportError> {
        current_xml(&loaded.xml, &loaded.scene, &loaded.pastes)
    }

    /// Takes `xml` as the project from here on.
    pub(crate) fn adopt(&mut self, xml: String) -> Result<(), ImportError> {
        let Some(loaded) = self.loaded.as_mut() else {
            return Ok(());
        };
        loaded.scene = parse_scene(&xml)?;
        loaded.xml = Arc::new(xml);
        loaded.pastes.clear();
        Ok(())
    }

    /// Runs a change to the project's XML. A failure is said and changes
    /// nothing.
    pub(crate) fn restructure<T>(
        &mut self,
        change: impl FnOnce(&str) -> Result<(String, T), ImportError>,
    ) -> Option<T> {
        let loaded = self.loaded.as_ref()?;
        let outcome = Self::xml_now(loaded)
            .and_then(|xml| change(&xml))
            .and_then(|(xml, out)| self.adopt(xml).map(|()| out));
        match outcome {
            Ok(out) => {
                if let Some(loaded) = self.loaded.as_mut() {
                    loaded.missing_fonts = missing_fonts_in(&loaded.scene);
                }
                self.mark = None;
                Some(out)
            }
            Err(e) => {
                self.notice = Some(e.to_string());
                None
            }
        }
    }

    pub(crate) fn delete_selected(&mut self) {
        let ids = self.selection();
        if ids.is_empty() {
            return;
        }
        self.commit(false);
        let Some(loose) = self.restructure(|xml| edit::delete_layers(xml, &ids)) else {
            return;
        };
        self.selected = None;
        self.also.clear();
        let mut said = format!("deleted {} (Ctrl+Z)", count(ids.len()));
        if loose > 0 {
            said.push_str(&format!(", {loose} unparented"));
        }
        self.notice = Some(said);
        self.commit(false);
    }

    /// Whether every selected layer is hidden, so the button can offer to show.
    pub(crate) fn selection_hidden(&self) -> bool {
        let Some(loaded) = &self.loaded else {
            return false;
        };
        let ids = self.selection();
        !ids.is_empty()
            && loaded
                .scene
                .all_layers()
                .iter()
                .filter(|l| ids.contains(&l.id))
                .all(|l| l.hidden)
    }

    pub(crate) fn toggle_hidden(&mut self) {
        let ids = self.selection();
        if ids.is_empty() {
            return;
        }
        let hide = !self.selection_hidden();
        self.commit(false);
        if self
            .restructure(|xml| edit::set_hidden(xml, &ids, hide).map(|x| (x, ())))
            .is_some()
        {
            let word = if hide { "hid" } else { "showed" };
            self.notice = Some(format!("{word} {}", count(ids.len())));
            self.commit(false);
        }
    }

    /// Ctrl+C.
    pub(crate) fn copy_selected(&mut self) {
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        if ids.is_empty() {
            self.notice = Some("select a layer to copy".into());
            return;
        }
        let name = loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| l.id == ids[0])
            .map(|l| ui::shorten(&ui::display_name(l), 24))
            .unwrap_or_default();
        let board = (|| -> Result<Board, ImportError> {
            let here = edit::copy_layers(&Self::xml_now(loaded)?, &ids)?;
            let project = build_project(
                &loaded.xml,
                &loaded.scene,
                &swaps_of(loaded),
                &loaded.pastes,
                |uri| loaded.media.bytes(uri),
            )?;
            let away = edit::copy_layers(&project.xml, &ids)?;
            let used: HashSet<String> = away
                .media_uris()
                .iter()
                .map(|uri| slots::file_name(uri).to_string())
                .collect();
            let files = project
                .files
                .into_iter()
                .filter(|f| used.contains(&f.name))
                .collect();
            Ok(Board {
                here,
                away,
                files,
                from: loaded.serial,
                name: name.clone(),
            })
        })();
        match board {
            Ok(board) => {
                self.notice = Some(format!("copied {}", count(board.len())));
                self.board = Some(board);
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// The copied layers ready to go into the open project. From another
    /// project, their media comes into this one first.
    fn clip_for_here(&mut self) -> Option<(LayerClip, bool)> {
        let board = self.board.as_ref()?;
        let loaded = self.loaded.as_mut()?;
        if board.from == loaded.serial {
            return Some((board.here.clone(), true));
        }
        let mut clip = board.away.clone();
        let mut renames = HashMap::new();
        let mut store = None;
        for uri in clip.media_uris() {
            let name = slots::file_name(&uri);
            let Some(file) = board.files.iter().find(|f| f.name == name) else {
                continue;
            };
            let has = loaded.media.bytes(&uri);
            if has == Some(file.bytes.as_slice()) {
                continue;
            }
            // This project may use the same name for a different file.
            let (uri_here, name_here) = if has.is_some() {
                let name = format!("{}-{name}", file.hash.chars().take(8).collect::<String>());
                let renamed = format!("amproj:{name}");
                renames.insert(uri.clone(), renamed.clone());
                (renamed, name)
            } else {
                (uri.clone(), name.to_string())
            };
            let store = store.get_or_insert_with(|| loaded.media.snapshot());
            store.insert(
                &file.hash,
                mime_of(std::path::Path::new(&name_here)),
                file.bytes.clone(),
            );
            if uri_here.starts_with("amproj:") {
                store.alias(&name_here, &file.hash);
            }
        }
        if let Err(e) = clip.rename_media(&renames) {
            self.notice = Some(e.to_string());
            return None;
        }
        if let Some(store) = store {
            loaded.media = Arc::new(store);
            self.thumbs.clear();
        }
        Some((clip, false))
    }

    /// Ctrl+V: the copied layers again, as new ones above the selected layer.
    pub(crate) fn paste_layers(&mut self) {
        if self.board.is_none() {
            self.notice = Some("copy a layer first (Ctrl+C)".into());
            return;
        }
        self.commit(false);
        let above = self.selection().first().copied();
        let Some((clip, same)) = self.clip_for_here() else {
            return;
        };
        let Some(put) = self.restructure(|xml| edit::insert_layers(xml, &clip, above, same)) else {
            return;
        };
        self.select_all_of(&put);
        let mut said = format!("pasted {}", count(put.len()));
        if let Some(loaded) = &self.loaded {
            let late = loaded
                .scene
                .all_layers()
                .iter()
                .any(|l| put.contains(&l.id) && l.start_time >= loaded.scene.total_time_ms);
            if late {
                said.push_str(" - it starts after this project ends");
            }
        }
        self.notice = Some(said);
        self.commit(false);
    }

    /// Ctrl+Shift+V.
    pub(crate) fn open_style_sheet(&mut self) {
        if self.board.is_none() {
            self.notice = Some("copy a layer first (Ctrl+C)".into());
        } else if self.selection().is_empty() {
            self.notice = Some("select the layers to paste the style onto".into());
        } else {
            self.style_open = true;
        }
    }

    /// Replaces the chosen kinds of style on every selected layer.
    pub(crate) fn apply_style(&mut self) {
        self.style_open = false;
        let targets = self.selection();
        let want = self.want;
        let Some(offers) = self.board.as_ref().map(Board::offers) else {
            return;
        };
        let chosen = [
            (want.color_fill, offers.color_fill),
            (want.border_shadow, offers.border_shadow),
            (want.blending_opacity, offers.blending_opacity),
            (want.move_transform, offers.move_transform),
            (want.text, offers.text),
            (want.effects, offers.effects),
            (want.speed, offers.speed),
        ];
        if targets.is_empty() || !chosen.iter().any(|&(want, has)| want && has) {
            self.notice = Some("nothing chosen to paste".into());
            return;
        }
        self.commit(false);
        let clip = if want.color_fill && offers.color_fill {
            self.clip_for_here().map(|(clip, _)| clip)
        } else {
            self.board.as_ref().map(|b| b.here.clone())
        };
        let Some(clip) = clip else {
            return;
        };
        if self
            .restructure(|xml| edit::paste_style(xml, &clip, &targets, want).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("pasted the style onto {}", count(targets.len())));
            self.commit(false);
        }
    }

    /// Makes the selection larger or smaller, each layer about its own anchor.
    pub(crate) fn scale_selected(&mut self, factor: f32) {
        if self.drag.is_some() {
            return;
        }
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        let ids = movers(&loaded.scene, &ids);
        if ids.is_empty() {
            return;
        }
        let key = self.autokey.then_some(self.playhead_ms);
        if self
            .restructure(|xml| edit::scale_layers_at(xml, &ids, factor, key).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("scaled {}", count(ids.len())));
            // A run of wheel notches undoes as one.
            self.commit(true);
        }
    }

    /// Moves the selection nearer to or further from the camera.
    pub(crate) fn push_selected(&mut self, by: f32) {
        if self.drag.is_some() {
            return;
        }
        let ids = self.selection();
        let Some(loaded) = &self.loaded else { return };
        let ids = movers(&loaded.scene, &ids);
        if ids.is_empty() {
            return;
        }
        if self
            .restructure(|xml| edit::push_layers(xml, &ids, by).map(|x| (x, ())))
            .is_some()
        {
            self.notice = Some(format!("moved {} in depth", count(ids.len())));
            self.commit(true);
        }
    }

    /// A press on the preview that is not on a handle: keeps the selection if it
    /// lands inside the selected layer's box, else takes the layer on top there
    /// (with Shift, adds it to the selection or takes it away), and on bare
    /// canvas lets go of the selection.
    fn pick_at(&mut self, at: Point<Pixels>, shift: bool) {
        let (Some(loaded), Some((origin, s))) = (self.loaded.as_ref(), self.preview_map()) else {
            return;
        };
        let point = [
            (f32::from(at.x) - origin[0]) / s,
            (f32::from(at.y) - origin[1]) / s,
        ];
        let quads = crate::raster::selection_quads(&loaded.scene, self.playhead_ms);
        let top = quads
            .iter()
            .rev()
            .find(|(_, q)| crate::raster::quad_holds(q, point))
            .map(|(id, _)| *id);
        let chosen = self.selection();
        let inside_chosen = quads
            .iter()
            .any(|(id, q)| chosen.contains(id) && crate::raster::quad_holds(q, point));
        match top {
            Some(id) if shift => self.click_layer(id, true),
            _ if inside_chosen && !shift => {}
            Some(id) => self.click_layer(id, false),
            None if shift => {}
            None => {
                self.mark = None;
                self.selected = None;
                self.also.clear();
            }
        }
    }

    pub(crate) fn begin_drag(&mut self, at: Point<Pixels>, shift: bool) {
        let mode = self.mode_at(at);
        if mode == Mode::Move {
            self.pick_at(at, shift);
            // Shift only changes who is selected.
            if shift {
                return;
            }
        }
        let ids = self.selection();
        self.commit(false);
        let Some(loaded) = &self.loaded else { return };
        let ids = movers(&loaded.scene, &ids);
        if ids.is_empty() {
            return;
        }
        let Ok(xml) = Self::xml_now(loaded) else {
            return;
        };
        let Ok(scene) = parse_scene(&xml) else { return };
        // The lines a move can line up with.
        let carried = carriers(&scene);
        let quads = crate::raster::selection_quads(&scene, self.playhead_ms);
        let moving: Vec<[[f32; 2]; 4]> = quads
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(_, q)| *q)
            .collect();
        let others: Vec<[f32; 4]> = quads
            .iter()
            .filter(|(id, _)| {
                !ids.contains(id)
                    && !carried
                        .get(id)
                        .is_some_and(|above| above.iter().any(|a| ids.contains(a)))
            })
            .filter_map(|(_, q)| extent(&[*q]))
            .collect();
        self.mark = None;
        self.guides.clear();
        let centres: Vec<(u32, [f32; 2])> = quads
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(id, q)| (*id, [(q[0][0] + q[2][0]) / 2.0, (q[0][1] + q[2][1]) / 2.0]))
            .collect();
        self.drag = Some(Drag {
            from: at,
            xml,
            scene,
            ids,
            moved: false,
            mode,
            base: extent(&moving),
            others,
            centres,
        });
    }

    /// Where the preview's picture sits in the window: the window position of
    /// project (0, 0), and window pixels per project pixel.
    pub(crate) fn preview_map(&self) -> Option<([f32; 2], f32)> {
        let scene = &self.loaded.as_ref()?.scene;
        let area = (*self.stage.borrow())?;
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        let s = (w / scene.width.max(1.0)).min(h / scene.height.max(1.0));
        (s > 0.0 && s.is_finite()).then(|| {
            (
                [
                    f32::from(area.origin.x) + (w - scene.width * s) / 2.0,
                    f32::from(area.origin.y) + (h - scene.height * s) / 2.0,
                ],
                s,
            )
        })
    }

    /// The box and handles of the selection, in the window: the layer's own
    /// box for one layer, the box around all of them for several.
    pub(crate) fn handles(&self) -> Option<Handles> {
        let loaded = self.loaded.as_ref()?;
        let ids = movers(&loaded.scene, &self.selection());
        let quads: Vec<[[f32; 2]; 4]> = ids
            .iter()
            .filter_map(|&id| crate::raster::selection_quad(&loaded.scene, id, self.playhead_ms))
            .collect();
        let quad = match quads[..] {
            [] => return None,
            [one] => one,
            _ => {
                let [x0, y0, x1, y1] = extent(&quads)?;
                [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
            }
        };
        let (origin, s) = self.preview_map()?;
        let corners = quad.map(|p| [origin[0] + p[0] * s, origin[1] + p[1] * s]);
        let top = [
            (corners[0][0] + corners[1][0]) / 2.0,
            (corners[0][1] + corners[1][1]) / 2.0,
        ];
        let middle = [
            (corners[0][0] + corners[2][0]) / 2.0,
            (corners[0][1] + corners[2][1]) / 2.0,
        ];
        let out = [top[0] - middle[0], top[1] - middle[1]];
        let length = (out[0] * out[0] + out[1] * out[1]).sqrt().max(0.001);
        let turn = [top[0] + out[0] / length * STEM, top[1] + out[1] / length * STEM];
        Some(Handles {
            corners,
            turn,
            stem: top,
        })
    }

    /// What the pointer at `at` is on: a handle, the inside of the box or
    /// nothing of it.
    fn over(&self, at: [f32; 2]) -> Over {
        let Some(handles) = self.handles() else {
            return Over::Nothing;
        };
        let near = |p: [f32; 2]| ((p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2)).sqrt() <= GRAB;
        if near(handles.turn) {
            return Over::Turn;
        }
        if let Some(i) = handles.corners.iter().position(|&c| near(c)) {
            return Over::Corner(i);
        }
        if crate::raster::quad_holds(&handles.corners, at) {
            Over::Inside
        } else {
            Over::Nothing
        }
    }

    /// The pointer that says what a press at `at` would do.
    pub(crate) fn cursor_at(&self, at: Point<Pixels>) -> gpui::CursorStyle {
        use gpui::CursorStyle as C;
        if let Some(drag) = &self.drag {
            return match drag.mode {
                Mode::Move => C::ClosedHand,
                Mode::Turn { .. } => C::Crosshair,
                Mode::Scale { .. } => self.scale_cursor(at),
            };
        }
        match self.over([f32::from(at.x), f32::from(at.y)]) {
            Over::Turn => C::Crosshair,
            Over::Corner(_) => self.scale_cursor(at),
            Over::Inside => C::OpenHand,
            Over::Nothing => C::Arrow,
        }
    }

    /// The two-headed arrow along the line from the box's middle to the pointer.
    fn scale_cursor(&self, at: Point<Pixels>) -> gpui::CursorStyle {
        use gpui::CursorStyle as C;
        let Some(h) = self.handles() else {
            return C::Arrow;
        };
        let c = h.corners;
        let middle = [(c[0][0] + c[2][0]) / 2.0, (c[0][1] + c[2][1]) / 2.0];
        // While a corner is held the line goes to the pointer, else to the
        // nearest corner.
        let target = match self.over([f32::from(at.x), f32::from(at.y)]) {
            Over::Corner(i) => c[i],
            _ => [f32::from(at.x), f32::from(at.y)],
        };
        let mut angle = (target[1] - middle[1]).atan2(target[0] - middle[0]).to_degrees();
        if angle < 0.0 {
            angle += 180.0;
        }
        if angle >= 180.0 {
            angle -= 180.0;
        }
        // 0 is along the screen's x axis and the angle grows clockwise.
        match ((angle + 22.5) / 45.0).floor() as i32 % 4 {
            0 => C::ResizeLeftRight,
            1 => C::ResizeUpLeftDownRight,
            2 => C::ResizeUpDown,
            _ => C::ResizeUpRightDownLeft,
        }
    }

    /// What a press at `at` takes hold of: a handle of the selection's box, or
    /// else the selection itself.
    fn mode_at(&self, at: Point<Pixels>) -> Mode {
        let (Some(handles), Some((origin, s))) = (self.handles(), self.preview_map()) else {
            return Mode::Move;
        };
        let at = [f32::from(at.x), f32::from(at.y)];
        let to_project = |p: [f32; 2]| [(p[0] - origin[0]) / s, (p[1] - origin[1]) / s];
        let c = handles.corners;
        let middle = to_project([(c[0][0] + c[2][0]) / 2.0, (c[0][1] + c[2][1]) / 2.0]);
        let here = to_project(at);
        let (dx, dy) = (here[0] - middle[0], here[1] - middle[1]);
        match self.over(at) {
            Over::Turn => Mode::Turn {
                pivot: middle,
                start: dy.atan2(dx),
            },
            Over::Corner(_) => Mode::Scale {
                pivot: middle,
                start: (dx * dx + dy * dy).sqrt().max(1.0),
            },
            _ => Mode::Move,
        }
    }

    /// Project pixels for one pixel of the window over the preview.
    fn preview_ratio(&self) -> Option<f32> {
        let scene = &self.loaded.as_ref()?.scene;
        let area = (*self.stage.borrow())?;
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        (w > 0.0 && h > 0.0).then(|| (scene.width / w).max(scene.height / h))
    }

    pub(crate) fn drag_to(&mut self, to: Point<Pixels>) {
        let Some(ratio) = self.preview_ratio() else {
            return;
        };
        let map = self.preview_map();
        let key = self.autokey.then_some(self.playhead_ms);
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let by = [f32::from(to.x - drag.from.x), f32::from(to.y - drag.from.y)];
        // A click that wobbles is not a move.
        if !drag.moved && by[0].abs() < 4.0 && by[1].abs() < 4.0 {
            return;
        }
        drag.moved = true;
        self.playing = false;
        let next = match drag.mode {
            Mode::Move => {
                let mut delta = [by[0] * ratio, by[1] * ratio];
                self.guides.clear();
                if let Some(base) = drag.base {
                    let canvas = [drag.scene.width, drag.scene.height];
                    let (to, lines) = snapped(base, &drag.others, canvas, delta, SNAP * ratio);
                    delta = to;
                    self.guides = lines;
                }
                let moves: Vec<(u32, [f32; 2])> = drag
                    .ids
                    .iter()
                    .filter_map(|&id| {
                        crate::raster::local_delta(&drag.scene, id, self.playhead_ms, delta)
                            .map(|by| (id, by))
                    })
                    .collect();
                edit::offset_layers_at(&drag.xml, &moves, key)
            }
            Mode::Scale { pivot, start } | Mode::Turn { pivot, start } => {
                let Some((origin, s)) = map else { return };
                let here = [
                    (f32::from(to.x) - origin[0]) / s - pivot[0],
                    (f32::from(to.y) - origin[1]) / s - pivot[1],
                ];
                let ms = self.playhead_ms;
                // Several layers swing about the box's middle: each one also
                // goes to where that puts its own middle.
                let swing = |xml: Result<String, am_import::ImportError>,
                             to: &dyn Fn([f32; 2]) -> [f32; 2]| {
                    let xml = xml?;
                    if drag.ids.len() < 2 {
                        return Ok(xml);
                    }
                    let moves: Vec<(u32, [f32; 2])> = drag
                        .centres
                        .iter()
                        .filter_map(|&(id, c)| {
                            let now = to([c[0] - pivot[0], c[1] - pivot[1]]);
                            let by = [now[0] - (c[0] - pivot[0]), now[1] - (c[1] - pivot[1])];
                            crate::raster::local_delta(&drag.scene, id, ms, by).map(|d| (id, d))
                        })
                        .collect();
                    edit::offset_layers_at(&xml, &moves, key)
                };
                if matches!(drag.mode, Mode::Scale { .. }) {
                    let distance = (here[0] * here[0] + here[1] * here[1]).sqrt();
                    let factor = (distance / start).clamp(0.02, 50.0);
                    swing(edit::scale_layers_at(&drag.xml, &drag.ids, factor, key), &|v| {
                        [v[0] * factor, v[1] * factor]
                    })
                } else {
                    let mut degrees = (here[1].atan2(here[0]) - start).to_degrees();
                    // The short way round, so crossing the back of the circle
                    // does not spin the layer a full turn.
                    while degrees > 180.0 {
                        degrees -= 360.0;
                    }
                    while degrees < -180.0 {
                        degrees += 360.0;
                    }
                    let (sin, cos) = degrees.to_radians().sin_cos();
                    swing(edit::turn_layers_at(&drag.xml, &drag.ids, degrees, key), &|v| {
                        [v[0] * cos - v[1] * sin, v[0] * sin + v[1] * cos]
                    })
                }
            }
        };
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

    pub(crate) fn end_drag(&mut self) {
        self.guides.clear();
        if let Some(drag) = self.drag.take() {
            if drag.moved {
                self.notice = Some(match drag.mode {
                    Mode::Move => format!("moved {}", count(drag.ids.len())),
                    Mode::Scale { .. } => format!("scaled {}", count(drag.ids.len())),
                    Mode::Turn { .. } => format!("turned {}", count(drag.ids.len())),
                });
                self.commit(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_selected_layer_carries_is_not_moved_twice() {
        let scene = parse_scene(
            r#"<scene width="10" height="10" totalTime="100">
                <nullobj id="1" startTime="0" endTime="100"/>
                <shape id="2" parent="1" startTime="0" endTime="100"/>
                <group id="3" startTime="0" endTime="100">
                  <shape id="4" startTime="0" endTime="100"/>
                </group>
            </scene>"#,
        )
        .expect("parses");
        assert_eq!(movers(&scene, &[2, 1, 4, 3]), [1, 3]);
        assert_eq!(movers(&scene, &[2, 4]), [2, 4]);
    }

    #[test]
    fn a_move_holds_on_to_the_middle_and_edges_it_comes_near() {
        // A 20x20 box at 30..50 on a 100x200 canvas, beside another at 72..92.
        let base = [30.0, 80.0, 50.0, 100.0];
        let others = [[72.0, 10.0, 92.0, 30.0]];
        // Its middle is 4 left of the canvas middle (50): 4 pixels of move put
        // it on, and the line is shown.
        let (by, lines) = snapped(base, &others, [100.0, 200.0], [14.0, 0.5], 6.0);
        assert!((by[0] - 10.0).abs() < 1e-4, "{by:?}");
        assert_eq!(lines[0], Guide { vertical: true, at: 50.0 });
        // 0.5 down is nowhere near a line on this axis except the middle at 100:
        // the bottom edge is at 100.5, half a pixel off.
        assert!((by[1] - 0.0).abs() < 1e-4, "{by:?}");
        assert!(lines.contains(&Guide { vertical: false, at: 100.0 }));
        // Far from every line, nothing holds.
        let (by, lines) = snapped(base, &others, [100.0, 200.0], [5.0, 40.0], 3.0);
        assert_eq!(by, [5.0, 40.0]);
        assert!(lines.is_empty());
        // Another layer's edge is a line too.
        let (by, lines) = snapped(base, &others, [100.0, 200.0], [21.5, 40.0], 3.0);
        assert!((by[0] - 22.0).abs() < 1e-4, "{by:?}");
        assert_eq!(lines[0], Guide { vertical: true, at: 72.0 });
    }

    #[test]
    fn a_move_on_screen_is_turned_into_the_parents_numbers() {
        let scene = parse_scene(
            r#"<scene width="100" height="100" totalTime="100">
                <nullobj id="1" startTime="0" endTime="100">
                  <transform><scale value="2,2"/><rotation value="90"/></transform>
                </nullobj>
                <shape id="2" parent="1" startTime="0" endTime="100"/>
            </scene>"#,
        )
        .expect("parses");
        let [x, y] = crate::raster::local_delta(&scene, 2, 0.0, [10.0, 0.0]).expect("found");
        // The parent turns a quarter and doubles: ten pixels right on screen is
        // five "up" in the child's own numbers.
        assert!(x.abs() < 1e-3 && (y + 5.0).abs() < 1e-3, "{x} {y}");
    }
}
