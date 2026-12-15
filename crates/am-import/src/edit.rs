//! Changes to the shape of a project: layers taken out, copied, moved, restyled.
//!
//! All of it is done to the XML rather than to the parsed scene, so what Mota
//! does not read (borders, shadows, speed) travels with a layer and is still in
//! the saved file.

use std::collections::{HashMap, HashSet};

use am_core::scene::{layer_id, Layer, Scene};
use quick_xml::events::{BytesEnd, BytesStart, Event};

use crate::save::{
    children, end_of, fail, find_layer, get, read, replace_children, tag, with_attributes, write,
    LAYER_TAGS,
};
use crate::{parse_scene, ImportError};

type Events = Vec<Event<'static>>;

const MEDIA_ATTRS: [&str; 3] = ["fillImage", "fillVideo", "src"];

fn element<'a>(event: &'a Event<'static>) -> Option<&'a BytesStart<'static>> {
    match event {
        Event::Start(e) | Event::Empty(e) => Some(e),
        _ => None,
    }
}

fn is_layer(event: &Event<'static>) -> bool {
    element(event).is_some_and(|e| LAYER_TAGS.contains(&tag(e).as_str()))
}

fn id_of(event: &Event<'static>) -> Option<u32> {
    element(event)
        .and_then(|e| get(e, "id"))
        .and_then(|v| layer_id(&v))
}

/// Where every layer starts, outside precompositions: a precomposition numbers
/// its layers on its own.
fn layer_starts(events: &[Event<'static>]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < events.len() {
        if is_layer(&events[i]) {
            out.push(i);
            if element(&events[i]).is_some_and(|e| tag(e) == "embedScene") {
                i = end_of(events, i);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Changes attributes of the element at `at`, keeping it open or empty.
fn set_attributes(
    events: &mut Events,
    at: usize,
    drop: &[&str],
    add: &[(&str, String)],
) -> Result<(), ImportError> {
    let (e, empty) = match &events[at] {
        Event::Start(e) => (e, false),
        Event::Empty(e) => (e, true),
        _ => return Ok(()),
    };
    let next = with_attributes(e, drop, |_, _| None, add)?;
    events[at] = if empty {
        Event::Empty(next)
    } else {
        Event::Start(next)
    };
    Ok(())
}

/// The targets as element ranges, in file order, without any that sit inside
/// another one.
fn ranges(events: &[Event<'static>], ids: &[u32]) -> Vec<(usize, usize, u32)> {
    let mut found: Vec<(usize, usize, u32)> = ids
        .iter()
        .filter_map(|&id| find_layer(events, id).map(|a| (a, end_of(events, a), id)))
        .collect();
    found.sort();
    found.dedup();
    let mut out: Vec<(usize, usize, u32)> = Vec::new();
    for range in found {
        if out.last().is_none_or(|last| range.0 >= last.1) {
            out.push(range);
        }
    }
    out
}

/// Where a parent holds its children when it is at rest: the first value of
/// each of its channels. Movement it had is gone with it.
#[derive(Clone, Copy)]
struct Rest {
    location: [f32; 2],
    z: f32,
    scale: [f32; 2],
    rotation: f32,
    anchor: [f32; 2],
}

impl Rest {
    fn of(layer: &Layer) -> Self {
        let t = &layer.transform;
        Self {
            location: t.location.sample(0.0),
            z: t.z.sample(0.0),
            scale: t.scale.sample(0.0),
            rotation: t.rotation.sample(0.0),
            anchor: t.anchor.sample(0.0),
        }
    }

    /// A point in the child's numbers, in the numbers above this parent.
    fn place(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let x = (x - self.anchor[0]) * self.scale[0];
        let y = (y - self.anchor[1]) * self.scale[1];
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        [
            self.location[0] + x * cos - y * sin,
            self.location[1] + x * sin + y * cos,
        ]
    }
}

fn find<'a>(layers: &'a [Layer], id: u32) -> Option<&'a Layer> {
    layers.iter().find_map(|l| {
        if l.id == id {
            Some(l)
        } else {
            find(&l.children, id)
        }
    })
}

/// Rewrites the child at `at` to sit where the parents in `lost` (nearest
/// first) had it.
fn keep_in_place(events: &mut Events, at: usize, lost: &[Rest]) -> Result<(), ImportError> {
    if lost.is_empty() {
        return Ok(());
    }
    change_channel(events, at, "location", "0,0,0", |[x, y, z]| {
        let ([x, y], z) = lost
            .iter()
            .fold(([x, y], z), |(p, z), rest| (rest.place(p), z + rest.z));
        [x, y, z]
    })?;
    let grow = lost.iter().fold([1.0f32, 1.0], |g, r| {
        [g[0] * r.scale[0], g[1] * r.scale[1]]
    });
    if grow != [1.0, 1.0] {
        change_channel(events, at, "scale", "1,1", |[x, y, z]| {
            [x * grow[0], y * grow[1], z]
        })?;
    }
    let turn: f32 = lost.iter().map(|r| r.rotation).sum();
    if turn != 0.0 {
        change_channel(events, at, "rotation", "0", |[a, b, c]| [a + turn, b, c])?;
    }
    Ok(())
}

/// Takes layers out. Layers that were parented to one of them come loose; how
/// many did is returned with the new XML.
pub fn delete_layers(xml: &str, ids: &[u32]) -> Result<(String, usize), ImportError> {
    let scene: Scene = parse_scene(xml)?;
    let mut events = read(xml)?;
    let mut gone = HashSet::new();
    for (a, b, _) in ranges(&events, ids).into_iter().rev() {
        let inside = &events[a..b];
        gone.extend(
            layer_starts(inside)
                .into_iter()
                .filter_map(|i| id_of(&inside[i])),
        );
        events.drain(a..b);
    }
    let mut loose = 0;
    for i in layer_starts(&events) {
        let parent = element(&events[i])
            .and_then(|e| get(e, "parent"))
            .and_then(|v| layer_id(&v));
        if !parent.is_some_and(|p| gone.contains(&p)) {
            continue;
        }
        // Up past every parent that is going, to one that stays, if any.
        let mut next = parent;
        let mut lost: Vec<Rest> = Vec::new();
        while let Some(layer) = next
            .filter(|p| gone.contains(p) && lost.len() < 64)
            .and_then(|p| find(&scene.layers, p))
        {
            lost.push(Rest::of(layer));
            next = layer.parent;
        }
        match next.filter(|p| !gone.contains(p)) {
            Some(to) => set_attributes(&mut events, i, &[], &[("parent", to.to_string())])?,
            None => set_attributes(&mut events, i, &["parent"], &[])?,
        }
        keep_in_place(&mut events, i, &lost)?;
        loose += 1;
    }
    write(&events).map(|xml| (xml, loose))
}

pub fn set_hidden(xml: &str, ids: &[u32], hidden: bool) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        if hidden {
            set_attributes(&mut events, at, &[], &[("hidden", "true".into())])?;
        } else {
            set_attributes(&mut events, at, &["hidden"], &[])?;
        }
    }
    write(&events)
}

/// Layers picked up to be put down again, here or in another project.
#[derive(Clone, Debug)]
pub struct LayerClip {
    layers: Vec<Events>,
    /// The `<media>` entries they name.
    media: Vec<Events>,
    /// Which of `layers` styles are pasted from.
    primary: usize,
}

/// The first of `ids` is the one styles are later taken from.
pub fn copy_layers(xml: &str, ids: &[u32]) -> Result<LayerClip, ImportError> {
    let events = read(xml)?;
    let found = ranges(&events, ids);
    if found.is_empty() {
        return Err(fail("there is nothing there that can be copied"));
    }
    let primary = found
        .iter()
        .position(|&(_, _, id)| Some(&id) == ids.first())
        .unwrap_or(0);
    let layers: Vec<Events> = found.iter().map(|&(a, b, _)| events[a..b].to_vec()).collect();
    let used: HashSet<String> = layers
        .iter()
        .flatten()
        .filter_map(element)
        .flat_map(|e| MEDIA_ATTRS.iter().filter_map(|key| get(e, key)))
        .collect();
    let media = root_media(&events)
        .into_iter()
        .filter(|&(a, _)| {
            element(&events[a])
                .and_then(|e| get(e, "uri"))
                .is_some_and(|uri| used.contains(&uri))
        })
        .map(|(a, b)| events[a..b].to_vec())
        .collect();
    Ok(LayerClip {
        layers,
        media,
        primary,
    })
}

fn root(events: &[Event<'static>]) -> Result<usize, ImportError> {
    events
        .iter()
        .position(|e| matches!(e, Event::Start(e) if tag(e) == "scene"))
        .ok_or_else(|| fail("the project has no scene"))
}

fn root_media(events: &[Event<'static>]) -> Vec<(usize, usize)> {
    root(events).map_or_else(|_| Vec::new(), |at| children(events, at, "media"))
}

impl LayerClip {
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Every media URI the layers name.
    pub fn media_uris(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .layers
            .iter()
            .flatten()
            .filter_map(element)
            .flat_map(|e| MEDIA_ATTRS.iter().filter_map(|key| get(e, key)))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Points the clip at different media URIs, as when the project it goes
    /// into already uses one of its names for another file.
    pub fn rename_media(&mut self, renames: &HashMap<String, String>) -> Result<(), ImportError> {
        if renames.is_empty() {
            return Ok(());
        }
        for events in self.layers.iter_mut().chain(&mut self.media) {
            for event in events.iter_mut() {
                let (e, empty) = match event {
                    Event::Start(e) => (e, false),
                    Event::Empty(e) => (e, true),
                    _ => continue,
                };
                let next = with_attributes(
                    e,
                    &[],
                    |key, value| {
                        if !(MEDIA_ATTRS.contains(&key) || key == "uri") {
                            return None;
                        }
                        renames.get(value).map(|to| (key.to_string(), to.clone()))
                    },
                    &[],
                )?;
                *event = if empty {
                    Event::Empty(next)
                } else {
                    Event::Start(next)
                };
            }
        }
        Ok(())
    }

    fn source(&self) -> &[Event<'static>] {
        &self.layers[self.primary]
    }

    /// Which kinds of style the layer being copied from actually has.
    pub fn offers(&self) -> Style {
        let source = self.source();
        let Some(e) = element(&source[0]) else {
            return Style::default();
        };
        let name = tag(e);
        let has = |child: &str| !children(source, 0, child).is_empty();
        Style {
            color_fill: paints(&name),
            border_shadow: BORDERS.iter().any(|c| has(c)),
            blending_opacity: true,
            move_transform: true,
            text: name == "text",
            effects: has("effect"),
            speed: get(e, "speed").is_some() || has("speedMap"),
        }
    }

    pub fn effect_count(&self) -> usize {
        children(self.source(), 0, "effect").len()
    }
}

/// The smallest id from `after` upwards that nothing has.
fn free_id(used: &HashSet<u32>, after: &mut u32) -> u32 {
    loop {
        *after = after.wrapping_add(1).max(1);
        if !used.contains(after) {
            return *after;
        }
    }
}

/// The innermost group around `at`, or the scene.
fn container(events: &[Event<'static>], at: usize) -> Result<usize, ImportError> {
    let mut open = Vec::new();
    for (i, event) in events.iter().enumerate().take(at) {
        match event {
            Event::Start(_) => open.push(i),
            Event::End(_) => {
                open.pop();
            }
            _ => {}
        }
    }
    match open.last() {
        Some(&i) => Ok(i),
        None => root(events),
    }
}

fn direct_layer_ids(events: &[Event<'static>], at: usize) -> HashSet<u32> {
    LAYER_TAGS
        .iter()
        .flat_map(|name| children(events, at, name))
        .filter_map(|(a, _)| id_of(&events[a]))
        .collect()
}

/// Declares the clip's media in the project, where it is not already.
fn declare_media(events: &mut Events, media: &[Events]) -> Result<(), ImportError> {
    for entry in media {
        let Some(uri) = element(&entry[0]).and_then(|e| get(e, "uri")) else {
            continue;
        };
        let declared = root_media(events);
        if declared
            .iter()
            .any(|&(a, _)| element(&events[a]).and_then(|e| get(e, "uri")) == Some(uri.clone()))
        {
            continue;
        }
        let at = declared.last().map_or(root(events)? + 1, |&(_, b)| b);
        events.splice(at..at, entry.iter().cloned());
    }
    Ok(())
}

/// Puts copies of the clip's layers above the layer `above`, or on top of
/// everything. Each copy gets an id of its own; the new XML and the ids of the
/// layers put down are returned.
///
/// `same_project` keeps a copy parented to what its original was parented to.
pub fn insert_layers(
    xml: &str,
    clip: &LayerClip,
    above: Option<u32>,
    same_project: bool,
) -> Result<(String, Vec<u32>), ImportError> {
    let mut events = read(xml)?;
    declare_media(&mut events, &clip.media)?;

    let used: HashSet<u32> = layer_starts(&events)
        .into_iter()
        .filter_map(|i| id_of(&events[i]))
        .collect();
    let above = above.and_then(|id| find_layer(&events, id));
    let (at, inside) = match above {
        Some(a) => (end_of(&events, a), container(&events, a)?),
        None => {
            let scene = root(&events)?;
            (end_of(&events, scene) - 1, scene)
        }
    };
    let siblings = direct_layer_ids(&events, inside);

    let mut last = used.iter().copied().max().unwrap_or(0);
    let mut renumber = HashMap::new();
    for layer in &clip.layers {
        for i in layer_starts(layer) {
            if let Some(id) = id_of(&layer[i]) {
                renumber.insert(id, free_id(&used, &mut last));
            }
        }
    }

    let mut new = Vec::new();
    let mut put = Vec::new();
    for layer in &clip.layers {
        let mut layer = layer.clone();
        for i in layer_starts(&layer) {
            let Some(e) = element(&layer[i]) else {
                continue;
            };
            let id = get(e, "id").and_then(|v| layer_id(&v));
            let parent = get(e, "parent").and_then(|v| layer_id(&v));
            if let Some(to) = id.and_then(|id| renumber.get(&id)) {
                set_attributes(&mut layer, i, &[], &[("id", to.to_string())])?;
                if i == 0 {
                    put.push(*to);
                }
            }
            match parent {
                Some(p) if renumber.contains_key(&p) => {
                    set_attributes(&mut layer, i, &[], &[("parent", renumber[&p].to_string())])?;
                }
                Some(p) if i == 0 && !(same_project && siblings.contains(&p)) => {
                    set_attributes(&mut layer, i, &["parent"], &[])?;
                }
                _ => {}
            }
        }
        new.extend(layer);
    }
    events.splice(at..at, new);
    Ok((write(&events)?, put))
}

/// The element called `name` directly under `at`, added first if missing.
fn child_or_add(events: &mut Events, at: usize, name: &'static str) -> usize {
    if let Some(&(a, _)) = children(events, at, name).first() {
        return a;
    }
    if let Event::Empty(e) = &events[at] {
        let open = e.clone();
        let close = String::from_utf8_lossy(open.name().as_ref()).into_owned();
        events[at] = Event::Start(open);
        events.insert(at + 1, Event::End(BytesEnd::new(close)));
    }
    events.insert(at + 1, Event::Empty(BytesStart::new(name)));
    at + 1
}

/// Rewrites every value a transform channel holds, as up to three numbers (a
/// channel with fewer keeps as many as it had). `resting` is what the channel
/// is when the file leaves it out.
fn change_channel(
    events: &mut Events,
    layer: usize,
    channel: &'static str,
    resting: &str,
    change: impl Fn([f32; 3]) -> [f32; 3],
) -> Result<(), ImportError> {
    let apply = |text: &str| -> String {
        let parts: Vec<&str> = text.split(',').collect();
        let mut values = [0.0f32; 3];
        for (value, part) in values.iter_mut().zip(&parts) {
            let Ok(number) = part.trim().parse() else {
                return text.to_string();
            };
            *value = number;
        }
        let next = change(values);
        next.iter()
            .take(parts.len().min(3))
            .map(|v| format!("{v:.6}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let transform = child_or_add(events, layer, "transform");
    let at = child_or_add(events, transform, channel);
    let end = end_of(events, at);
    let mut written = false;
    for i in at..end {
        let Some(e) = element(&events[i]) else {
            continue;
        };
        let key = if tag(e) == "kf" { "v" } else { "value" };
        if let Some(value) = get(e, key) {
            let next = apply(&value);
            set_attributes(events, i, &[], &[(key, next)])?;
            written = true;
        }
    }
    if !written {
        set_attributes(events, at, &[], &[("value", apply(resting))])?;
    }
    Ok(())
}

/// Shifts layers by so many project pixels each, every keyframe with them.
pub fn offset_layers(xml: &str, moves: &[(u32, [f32; 2])]) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &(id, [dx, dy]) in moves {
        if let Some(at) = find_layer(&events, id) {
            change_channel(&mut events, at, "location", "0,0,0", |[x, y, z]| {
                [x + dx, y + dy, z]
            })?;
        }
    }
    write(&events)
}

/// Makes layers larger or smaller about their own anchors.
pub fn scale_layers(xml: &str, ids: &[u32], factor: f32) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        if let Some(at) = find_layer(&events, id) {
            change_channel(&mut events, at, "scale", "1,1", |[x, y, z]| {
                [x * factor, y * factor, z]
            })?;
        }
    }
    write(&events)
}

/// The kinds of thing "paste style" can carry across.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub color_fill: bool,
    pub border_shadow: bool,
    pub blending_opacity: bool,
    pub move_transform: bool,
    pub text: bool,
    pub effects: bool,
    pub speed: bool,
}

const BORDERS: [&str; 3] = ["border", "shadow", "path-stroke"];
const PLACEMENT: [&str; 7] = [
    "location", "scale", "rotation", "anchor", "skew", "pivot", "z",
];

fn paints(name: &str) -> bool {
    matches!(name, "shape" | "text" | "brush" | "solid" | "image")
}

/// Makes the target's attributes called `keys` the same as the source's.
fn copy_attributes(
    events: &mut Events,
    at: usize,
    source: &BytesStart,
    keys: &[&str],
) -> Result<(), ImportError> {
    let add: Vec<(&str, String)> = keys
        .iter()
        .filter_map(|&key| get(source, key).map(|v| (key, v)))
        .collect();
    let drop: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|&key| get(source, key).is_none())
        .collect();
    set_attributes(events, at, &drop, &add)
}

/// Makes the target's children called `name` the same as the source's: what was
/// there is replaced, never added to.
fn copy_children(
    events: &mut Events,
    at: usize,
    source: &[Event<'static>],
    source_at: usize,
    name: &str,
) {
    let new: Events = children(source, source_at, name)
        .into_iter()
        .flat_map(|(a, b)| source[a..b].to_vec())
        .collect();
    if !new.is_empty() || !children(events, at, name).is_empty() {
        replace_children(events, at, name, new);
    }
}

/// Copies the chosen styles of the clip's layer onto each target, replacing
/// what the target had of that kind.
pub fn paste_style(
    xml: &str,
    clip: &LayerClip,
    targets: &[u32],
    want: Style,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    if want.color_fill {
        declare_media(&mut events, &clip.media)?;
    }
    let source = clip.source();
    let from = element(&source[0]).ok_or_else(|| fail("nothing was copied"))?;
    let from_name = tag(from);
    let offers = clip.offers();

    for &id in targets {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        let name = element(&events[at]).map(tag).unwrap_or_default();
        if want.color_fill && offers.color_fill && paints(&name) {
            copy_attributes(
                &mut events,
                at,
                from,
                &["fillType", "fillImage", "fillVideo", "mediaFillMode"],
            )?;
            for child in ["fillColor", "gradient"] {
                copy_children(&mut events, at, source, 0, child);
            }
        }
        if want.border_shadow && offers.border_shadow {
            for child in BORDERS {
                copy_children(&mut events, at, source, 0, child);
            }
        }
        if want.text && from_name == "text" && name == "text" {
            copy_attributes(&mut events, at, from, &["size", "font", "align"])?;
        }
        if want.effects && offers.effects {
            copy_children(&mut events, at, source, 0, "effect");
        }
        if want.speed && offers.speed {
            copy_attributes(&mut events, at, from, &["speed"])?;
            copy_children(&mut events, at, source, 0, "speedMap");
        }
        if want.blending_opacity {
            copy_attributes(&mut events, at, from, &["blending"])?;
        }
        if want.blending_opacity || want.move_transform {
            let channels = PLACEMENT
                .iter()
                .filter(|_| want.move_transform)
                .chain(["opacity"].iter().filter(|_| want.blending_opacity));
            let source_transform = children(source, 0, "transform").first().map(|&(a, _)| a);
            for &channel in channels {
                let transform = child_or_add(&mut events, at, "transform");
                match source_transform {
                    Some(s) => copy_children(&mut events, transform, source, s, channel),
                    None => {
                        if !children(&events, transform, channel).is_empty() {
                            replace_children(&mut events, transform, channel, Vec::new());
                        }
                    }
                }
            }
        }
    }
    write(&events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_scene;

    const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <media uri="amproj:a.png" filename="a.png" type="image/png" sig="AA" />
  <nullobj id="9971397251102" startTime="0" endTime="1000"><transform><location value="50,50,0"/></transform></nullobj>
  <shape id="1" label="one" startTime="0" endTime="1000" fillType="media" fillImage="amproj:a.png" parent="9971397251102" s=".rect" blending="screen">
    <transform><location><kf t="0" v="1,2,3"/><kf t="1" v="11,12,13"/></location><opacity value="0.5"/></transform>
    <shadow direction="outside"><size value="32"/></shadow>
    <effect id="fx.one"><property name="p" type="float" value="2"/></effect>
  </shape>
  <shape id="2" label="two" startTime="0" endTime="1000" fillType="color" s=".rect">
    <effect id="fx.two"><property name="p" type="float" value="9"/></effect>
    <effect id="fx.three"/>
  </shape>
  <text id="3" startTime="0" endTime="1000" fillType="color" size="18"><content>halo</content></text>
</scene>"##;

    const NULL: u32 = 9971397251102u64 as u32;

    fn ids(xml: &str) -> Vec<u32> {
        parse_scene(xml).unwrap().layers.iter().map(|l| l.id).collect()
    }

    fn effects(layer: &am_core::scene::Layer) -> Vec<&str> {
        layer.effects.iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn deleting_a_parent_lets_its_children_go() {
        let (xml, loose) = delete_layers(XML, &[NULL, 2]).unwrap();
        assert_eq!(ids(&xml), [1, 3]);
        assert_eq!(loose, 1);
        let child = &parse_scene(&xml).unwrap().layers[0];
        assert_eq!(child.parent, None);
        // Where the parent at 50,50 had it.
        assert_eq!(child.transform.location.sample(0.0), [51.0, 52.0]);
        assert_eq!(child.transform.location.sample(1.0), [61.0, 62.0]);
    }

    #[test]
    fn a_child_keeps_its_place_and_moves_up_to_the_grandparent() {
        let xml = r#"<scene width="100" height="100" totalTime="100">
            <nullobj id="1" startTime="0" endTime="100"/>
            <nullobj id="2" parent="1" startTime="0" endTime="100"><transform>
              <location value="10,0,0"/><scale value="2,2"/><rotation value="90"/>
            </transform></nullobj>
            <shape id="3" parent="2" startTime="0" endTime="100"><transform>
              <location value="5,0,0"/><rotation value="15"/>
            </transform></shape></scene>"#;
        let (xml, _) = delete_layers(xml, &[2]).unwrap();
        let child = parse_scene(&xml).unwrap().layers[1].clone();
        assert_eq!(child.parent, Some(1));
        let [x, y] = child.transform.location.sample(0.0);
        assert!((x - 10.0).abs() < 1e-3 && (y - 10.0).abs() < 1e-3, "{x} {y}");
        assert_eq!(child.transform.scale.sample(0.0), [2.0, 2.0]);
        assert_eq!(child.transform.rotation.sample(0.0), 105.0);
    }

    #[test]
    fn hiding_can_be_taken_back() {
        let xml = set_hidden(XML, &[1, 3], true).unwrap();
        let hidden = |xml: &str| -> Vec<bool> {
            parse_scene(xml).unwrap().layers.iter().map(|l| l.hidden).collect()
        };
        assert_eq!(hidden(&xml), [false, true, false, true]);
        assert_eq!(hidden(&set_hidden(&xml, &[1, 3], false).unwrap()), [false; 4]);
    }

    #[test]
    fn a_pasted_layer_is_a_copy_of_its_own_above_the_target() {
        let clip = copy_layers(XML, &[1]).unwrap();
        let (xml, put) = insert_layers(XML, &clip, Some(2), true).unwrap();
        let scene = parse_scene(&xml).unwrap();
        assert_eq!(put.len(), 1);
        assert_eq!(ids(&xml), [NULL, 1, 2, put[0], 3]);
        let copy = &scene.layers[3];
        assert_eq!(copy.parent, Some(NULL));
        assert_eq!(effects(copy), ["fx.one"]);
        assert_eq!(copy.transform, scene.layers[1].transform);
        // The media entry is not declared twice.
        assert_eq!(scene.media.len(), 1);
        assert!(xml.matches("<shadow").count() == 2);
    }

    #[test]
    fn a_parent_copied_along_keeps_its_child() {
        let clip = copy_layers(XML, &[1, NULL]).unwrap();
        let other = r#"<scene width="10" height="10" totalTime="100"></scene>"#;
        let (xml, put) = insert_layers(other, &clip, None, false).unwrap();
        let scene = parse_scene(&xml).unwrap();
        assert_eq!(put.len(), 2);
        assert_eq!(scene.layers[1].parent, Some(scene.layers[0].id));
        assert_eq!(scene.media.len(), 1);
    }

    #[test]
    fn a_layer_pasted_elsewhere_drops_a_parent_it_left_behind() {
        let mut clip = copy_layers(XML, &[1]).unwrap();
        clip.rename_media(&HashMap::from([(
            "amproj:a.png".to_string(),
            "amproj:b.png".to_string(),
        )]))
        .unwrap();
        // The other project has a layer with the old parent's number.
        let other = format!(
            r#"<scene width="10" height="10" totalTime="100"><nullobj id="{NULL}" startTime="0" endTime="100"/></scene>"#
        );
        let (xml, _) = insert_layers(&other, &clip, None, false).unwrap();
        let scene = parse_scene(&xml).unwrap();
        assert_eq!(scene.layers[1].parent, None);
        assert_eq!(scene.media[0].uri, "amproj:b.png");
        assert!(xml.contains(r#"fillImage="amproj:b.png""#));
    }

    #[test]
    fn moving_and_scaling_shift_every_keyframe() {
        let xml = offset_layers(XML, &[(1, [10.0, -2.0]), (2, [5.0, 6.0])]).unwrap();
        let xml = scale_layers(&xml, &[1], 2.0).unwrap();
        let scene = parse_scene(&xml).unwrap();
        let one = &scene.layers[1].transform;
        assert_eq!(one.location.sample(0.0), [11.0, 0.0]);
        assert_eq!(one.location.sample(1.0), [21.0, 10.0]);
        assert_eq!((one.z.sample(0.0), one.z.sample(1.0)), (3.0, 13.0));
        assert_eq!(one.scale.sample(0.0), [2.0, 2.0]);
        // A layer the file gave no transform at all.
        assert_eq!(scene.layers[2].transform.location.sample(0.0), [5.0, 6.0]);
    }

    #[test]
    fn pasting_style_replaces_and_never_adds() {
        let clip = copy_layers(XML, &[1]).unwrap();
        let want = Style {
            effects: true,
            blending_opacity: true,
            border_shadow: true,
            ..Style::default()
        };
        let xml = paste_style(XML, &clip, &[2, 3], want).unwrap();
        let scene = parse_scene(&xml).unwrap();
        for n in [2, 3] {
            assert_eq!(effects(&scene.layers[n]), ["fx.one"]);
            assert_eq!(scene.layers[n].transform.opacity.sample(0.0), 0.5);
            assert_eq!(scene.layers[n].blend, scene.layers[1].blend);
            // What was not asked for stays.
            assert_eq!(scene.layers[n].transform.location.sample(0.0), [0.0, 0.0]);
        }
        assert_eq!(xml.matches("<shadow").count(), 3);
        assert_eq!(scene.layers[2].fill, parse_scene(XML).unwrap().layers[2].fill);
    }

    #[test]
    fn pasting_fill_and_movement_takes_the_picture_and_the_place() {
        let clip = copy_layers(XML, &[1]).unwrap();
        let want = Style {
            color_fill: true,
            move_transform: true,
            ..Style::default()
        };
        let xml = paste_style(XML, &clip, &[2], want).unwrap();
        let scene = parse_scene(&xml).unwrap();
        assert_eq!(scene.layers[2].fill, scene.layers[1].fill);
        assert_eq!(scene.layers[2].transform.location, scene.layers[1].transform.location);
        assert_eq!(scene.layers[2].transform.opacity.sample(0.0), 1.0);
        assert_eq!(effects(&scene.layers[2]), ["fx.two", "fx.three"]);
    }

    #[test]
    fn a_layer_without_a_kind_of_style_cannot_take_it_away() {
        let clip = copy_layers(XML, &[3]).unwrap();
        assert!(!clip.offers().effects && !clip.offers().border_shadow && clip.offers().text);
        let want = Style {
            effects: true,
            border_shadow: true,
            ..Style::default()
        };
        let xml = paste_style(XML, &clip, &[1], want).unwrap();
        assert_eq!(effects(&parse_scene(&xml).unwrap().layers[1]), ["fx.one"]);
    }
}
