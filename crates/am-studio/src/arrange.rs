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
}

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
        self.change_selected("moved", |xml, scene, ids| {
            let moves: Vec<(u32, [f32; 2])> = ids
                .iter()
                .filter_map(|&id| {
                    crate::raster::local_delta(scene, id, at, [x, y]).map(|by| (id, by))
                })
                .collect();
            edit::offset_layers(xml, &moves)
        });
    }

    pub(crate) fn turn_selected(&mut self, degrees: f32) {
        self.change_selected("turned", |xml, _, ids| edit::turn_layers(xml, ids, degrees));
    }

    pub(crate) fn fade_selected(&mut self, by: f32) {
        self.change_selected("faded", |xml, _, ids| edit::fade_layers(xml, ids, by));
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
        if self
            .restructure(|xml| edit::scale_layers(xml, &ids, factor).map(|x| (x, ())))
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

    pub(crate) fn begin_drag(&mut self, at: Point<Pixels>) {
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
        self.mark = None;
        self.drag = Some(Drag {
            from: at,
            xml,
            scene,
            ids,
            moved: false,
        });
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
        let delta = [by[0] * ratio, by[1] * ratio];
        let moves: Vec<(u32, [f32; 2])> = drag
            .ids
            .iter()
            .filter_map(|&id| {
                crate::raster::local_delta(&drag.scene, id, self.playhead_ms, delta)
                    .map(|by| (id, by))
            })
            .collect();
        let next = edit::offset_layers(&drag.xml, &moves);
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
        if let Some(drag) = self.drag.take() {
            if drag.moved {
                self.notice = Some(format!("moved {}", count(drag.ids.len())));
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
