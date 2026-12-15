//! Changes to the shape of a project: layers taken out, copied, moved, restyled.
//!
//! All of it is done to the XML rather than to the parsed scene, so what Mota
//! does not read (borders, shadows, speed) travels with a layer and is still in
//! the saved file.

use std::collections::{HashMap, HashSet};

use am_core::scene::{layer_id, Layer, Scene};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};

use crate::save::{
    children, end_of, fail, find_layer, get, name_of, read, replace_children, tag, with_attributes, write,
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

    /// The reverse of `place`: a point in the numbers above this parent, in the
    /// numbers of a child that sits where that point is.
    fn unplace(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let (x, y) = (x - self.location[0], y - self.location[1]);
        let (sin, cos) = (-self.rotation).to_radians().sin_cos();
        let (x, y) = (x * cos - y * sin, x * sin + y * cos);
        let k = |v: f32, by: f32| if by.abs() < 1.0e-6 { v } else { v / by };
        [
            k(x, self.scale[0]) + self.anchor[0],
            k(y, self.scale[1]) + self.anchor[1],
        ]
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
    // Last first: what is added to one layer must not move the next one's place.
    for i in layer_starts(&events).into_iter().rev() {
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

/// Sets how loud the sound of video layers is (`volume`, 1.0 as recorded) and
/// whether it is left out (`muted`). Either may be left as it is.
pub fn set_sound(
    xml: &str,
    ids: &[u32],
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        let mut drop: Vec<&str> = Vec::new();
        let mut add: Vec<(&str, String)> = Vec::new();
        if let Some(v) = volume {
            let v = v.clamp(0.0, 2.0);
            if (v - 1.0).abs() < 0.005 {
                drop.push("volume");
            } else {
                add.push(("volume", format!("{v:.2}")));
            }
        }
        match muted {
            Some(true) => add.push(("muted", "true".into())),
            Some(false) => drop.push("muted"),
            None => {}
        }
        set_attributes(&mut events, at, &drop, &add)?;
    }
    write(&events)
}

/// How fast a layer's footage runs (`speed`, 1.0 when absent).
fn speed_of(events: &Events, at: usize) -> f64 {
    element(&events[at])
        .and_then(|e| get(e, "speed"))
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(1.0)
}

/// Whether a layer plays footage: a video, or a precomposition.
fn plays_footage(events: &Events, at: usize) -> bool {
    element(&events[at]).is_some_and(|e| {
        tag(e) == "embedScene" || get(e, "fillVideo").is_some() || get(e, "inTime").is_some()
    })
}

/// Runs the footage of these layers at `speed` times as fast as recorded (1.0
/// is as recorded, 0.0 holds one frame). The layer keeps its place on the
/// timeline and the frame it starts on; it plays more or less of its footage.
/// Layers that play no footage, and ones driven by a speed curve of their own,
/// are left as they are. Returns the new XML and how many layers changed.
pub fn set_speed(xml: &str, ids: &[u32], speed: f32) -> Result<(String, usize), ImportError> {
    let mut events = read(xml)?;
    let speed = ((speed.clamp(0.0, 64.0) * 100.0).round() / 100.0) as f64;
    let mut changed = 0;
    for &id in ids {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        if !plays_footage(&events, at) || !children(&events, at, "speedMap").is_empty() {
            continue;
        }
        let (start, end) = (time_of(&events, at, "startTime"), time_of(&events, at, "endTime"));
        let in_time = time_of(&events, at, "inTime");
        let out = in_time + (((end - start).max(1)) as f64 * speed).round() as i64;
        let mut drop: Vec<&str> = Vec::new();
        let mut add = vec![("outTime", out.max(in_time + 1).to_string())];
        if (speed - 1.0).abs() < 0.005 {
            drop.push("speed");
        } else {
            add.push(("speed", format!("{speed}")));
        }
        set_attributes(&mut events, at, &drop, &add)?;
        changed += 1;
    }
    write(&events).map(|xml| (xml, changed))
}

/// Holds the frame the layer shows at `at` ms for the rest of the layer.
pub fn freeze_frame(xml: &str, id: u32, at: i64) -> Result<String, ImportError> {
    let events = read(xml)?;
    let found = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    if !plays_footage(&events, found) {
        return Err(fail("only video can be frozen"));
    }
    let (start, end) = (
        time_of(&events, found, "startTime"),
        time_of(&events, found, "endTime"),
    );
    if at < start || at > end {
        return Err(fail("the playhead is not inside that layer"));
    }
    let source = time_of(&events, found, "inTime")
        + ((at - start) as f64 * speed_of(&events, found)).round() as i64;
    let mut events = events;
    set_attributes(
        &mut events,
        found,
        &["speedMap"],
        &[
            ("inTime", source.to_string()),
            ("outTime", (source + 1).to_string()),
            ("speed", "0".to_string()),
        ],
    )?;
    write(&events)
}

/// Makes these layers show only where the layer just below them shows
/// (`clippingMask`), or lets them show everywhere again.
pub fn set_clipping_mask(xml: &str, ids: &[u32], on: bool) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        if on {
            set_attributes(&mut events, at, &[], &[("clippingMask", "true".to_string())])?;
        } else {
            set_attributes(&mut events, at, &["clippingMask"], &[])?;
        }
    }
    write(&events)
}

/// Names the bookmark within `reach` ms of `at` (an empty name clears it).
/// False when there is none there.
pub fn name_bookmark(xml: &str, at: i64, reach: i64, name: &str) -> Result<(String, bool), ImportError> {
    let mut events = read(xml)?;
    let scene = root(&events)?;
    let near = children(&events, scene, "bookmark")
        .into_iter()
        .filter_map(|(a, _)| {
            let t = element(&events[a]).and_then(|e| get(e, "t"))?.trim().parse::<f64>().ok()?;
            let gap = (t - at as f64).abs();
            (gap <= reach as f64).then_some((gap, a))
        })
        .min_by(|x, y| x.0.total_cmp(&y.0));
    let Some((_, a)) = near else {
        return write(&events).map(|xml| (xml, false));
    };
    let name = name.trim();
    if name.is_empty() {
        set_attributes(&mut events, a, &["label"], &[])?;
    } else {
        set_attributes(&mut events, a, &[], &[("label", name.to_string())])?;
    }
    write(&events).map(|xml| (xml, true))
}

/// Cuts a layer in two at `at` ms: the layer keeps the part before, a copy just
/// above it takes the part after. Both keep every keyframe at the second it
/// was at, and a video's second half carries on from where the first stops.
/// Returns the new XML and the id of the second half.
pub fn split_layer(xml: &str, id: u32, at: i64) -> Result<(String, u32), ImportError> {
    let events = read(xml)?;
    let found = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let (start, end) = (
        time_of(&events, found, "startTime"),
        time_of(&events, found, "endTime"),
    );
    if at <= start || at >= end {
        return Err(fail("the playhead is not inside that layer"));
    }
    let clip = copy_layers(xml, &[id])?;
    let (with_copy, put) = insert_layers(xml, &clip, Some(id), true)?;
    let second = *put.first().ok_or_else(|| fail("the copy was not made"))?;
    let first_half = trim_layer(&with_copy, id, start, at)?;
    let both = trim_layer(&first_half, second, at, end)?;
    Ok((both, second))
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
    offset_layers_at(xml, moves, None)
}

/// Like `offset_layers`; with a playhead, a position that is keyframed gets a
/// key there (its value moved) instead of every key moving.
pub fn offset_layers_at(
    xml: &str,
    moves: &[(u32, [f32; 2])],
    playhead_ms: Option<f64>,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &(id, [dx, dy]) in moves {
        if let Some(at) = find_layer(&events, id) {
            let key = key_time(&events, at, playhead_ms);
            change_channel_keyed(&mut events, at, "location", "0,0,0", key, |[x, y, z]| {
                [x + dx, y + dy, z]
            })?;
        }
    }
    write(&events)
}

/// Moves layers by so much along Z, every keyframe with them. A larger Z is
/// further from the camera.
pub fn push_layers(xml: &str, ids: &[u32], by: f32) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        let Some(at) = find_layer(&events, id) else {
            continue;
        };
        let transform = child_or_add(&mut events, at, "transform");
        if !children(&events, transform, "z").is_empty() {
            change_channel(&mut events, at, "z", "0", |[z, y, w]| [z + by, y, w])?;
        } else {
            // A flat file may write only x,y, and Z has nowhere to go until
            // the third number is there.
            widen_location(&mut events, transform)?;
            change_channel(&mut events, at, "location", "0,0,0", |[x, y, z]| {
                [x, y, z + by]
            })?;
        }
    }
    write(&events)
}

/// Gives every two-number position under `transform` its third, zero.
fn widen_location(events: &mut Events, transform: usize) -> Result<(), ImportError> {
    let Some(&(at, _)) = children(events, transform, "location").first() else {
        return Ok(());
    };
    for i in at..end_of(events, at) {
        let Some(e) = element(&events[i]) else {
            continue;
        };
        let key = if tag(e) == "kf" { "v" } else { "value" };
        if let Some(value) = get(e, key) {
            if value.split(',').count() == 2 {
                set_attributes(events, i, &[], &[(key, format!("{value},0"))])?;
            }
        }
    }
    Ok(())
}

/// Makes layers larger or smaller about their own anchors.
pub fn scale_layers(xml: &str, ids: &[u32], factor: f32) -> Result<String, ImportError> {
    scale_layers_at(xml, ids, factor, None)
}

pub fn scale_layers_at(
    xml: &str,
    ids: &[u32],
    factor: f32,
    playhead_ms: Option<f64>,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        if let Some(at) = find_layer(&events, id) {
            let key = key_time(&events, at, playhead_ms);
            change_channel_keyed(&mut events, at, "scale", "1,1", key, |[x, y, z]| {
                [x * factor, y * factor, z]
            })?;
        }
    }
    write(&events)
}

/// The layers that keep the scene's clock along with the one at `at`: itself
/// and, for a group, what is in it. A precomposition's insides run on a clock of
/// their own.
fn on_one_clock(events: &[Event<'static>], at: usize) -> Vec<usize> {
    let end = end_of(events, at);
    layer_starts(&events[at..end])
        .into_iter()
        .map(|i| at + i)
        .collect()
}

fn time_of(events: &[Event<'static>], at: usize, key: &str) -> i64 {
    element(&events[at])
        .and_then(|e| get(e, key))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Moves layers earlier or later, keyframes and all: they are written as
/// fractions of the layer's own window, so they travel with it.
pub fn shift_layers(xml: &str, ids: &[u32], by_ms: i64) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for (a, _, _) in ranges(&events, ids) {
        for at in on_one_clock(&events, a) {
            let start = time_of(&events, at, "startTime") + by_ms;
            let end = time_of(&events, at, "endTime") + by_ms;
            set_attributes(
                &mut events,
                at,
                &[],
                &[("startTime", start.to_string()), ("endTime", end.to_string())],
            )?;
        }
    }
    write(&events)
}

/// Gives a layer a new window. Everything it does stays at the second it was
/// at: each keyframe is rewritten as a fraction of the new window, those left
/// outside it included.
pub fn trim_layer(xml: &str, id: u32, start: i64, end: i64) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let at = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let (was_start, was_end) = (
        time_of(&events, at, "startTime"),
        time_of(&events, at, "endTime"),
    );
    let was = (was_end - was_start) as f64;
    let length = (end - start).max(1);
    if was > 0.0 && (start, end) != (was_start, was_end) {
        let stop = end_of(&events, at);
        let mut i = at + 1;
        while i < stop {
            let Some(e) = element(&events[i]) else {
                i += 1;
                continue;
            };
            let name = tag(e);
            // Layers inside, and a precomposition's scene, keep their own.
            if name == "scene" || LAYER_TAGS.contains(&name.as_str()) {
                i = end_of(&events, i);
                continue;
            }
            if name == "kf" {
                if let Some(t) = get(e, "t").and_then(|v| v.trim().parse::<f64>().ok()) {
                    let ms = was_start as f64 + t * was;
                    let t = (ms - start as f64) / length as f64;
                    set_attributes(&mut events, i, &[], &[("t", format!("{t:.6}"))])?;
                }
            }
            i += 1;
        }
    }

    let footage = element(&events[at]).is_some_and(|e| {
        tag(e) == "embedScene" || get(e, "fillVideo").is_some() || get(e, "inTime").is_some()
    });
    let mut add = vec![
        ("startTime", start.to_string()),
        ("endTime", (start + length).to_string()),
    ];
    if footage {
        let speed = speed_of(&events, at);
        let in_time = time_of(&events, at, "inTime") + ((start - was_start) as f64 * speed).round() as i64;
        add.push(("inTime", in_time.to_string()));
        add.push(("outTime", (in_time + (length as f64 * speed).round() as i64).to_string()));
    }
    set_attributes(&mut events, at, &[], &add)?;
    write(&events)
}

/// Puts layers just above or just below `target` in the stack. Only layers of
/// one group (or of the scene) can change places.
pub fn restack_layers(
    xml: &str,
    ids: &[u32],
    target: u32,
    above: bool,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let found = ranges(&events, ids);
    let to = find_layer(&events, target).ok_or_else(|| fail("that layer is gone"))?;
    let home = container(&events, to)?;
    for &(a, b, _) in &found {
        if (a..b).contains(&to) {
            return Err(fail("a layer cannot go above or below itself"));
        }
        if container(&events, a)? != home {
            return Err(fail("layers can only change places inside one group"));
        }
    }
    // Taken out from the back, so the earlier ranges stay where they are.
    let mut taken: Vec<Events> = found
        .iter()
        .rev()
        .map(|&(a, b, _)| events.drain(a..b).collect())
        .collect();
    taken.reverse();
    let to = find_layer(&events, target).ok_or_else(|| fail("that layer is gone"))?;
    // The file lists back to front: above on screen is later in the file.
    let put = if above { end_of(&events, to) } else { to };
    events.splice(put..put, taken.into_iter().flatten());
    write(&events)
}

/// Turns layers, every keyframe with them.
pub fn turn_layers(xml: &str, ids: &[u32], degrees: f32) -> Result<String, ImportError> {
    turn_layers_at(xml, ids, degrees, None)
}

pub fn turn_layers_at(
    xml: &str,
    ids: &[u32],
    degrees: f32,
    playhead_ms: Option<f64>,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        if let Some(at) = find_layer(&events, id) {
            let key = key_time(&events, at, playhead_ms);
            change_channel_keyed(&mut events, at, "rotation", "0", key, |[a, b, c]| {
                [a + degrees, b, c]
            })?;
        }
    }
    write(&events)
}

/// Makes layers more or less opaque, every keyframe with them.
pub fn fade_layers(xml: &str, ids: &[u32], by: f32) -> Result<String, ImportError> {
    fade_layers_at(xml, ids, by, None)
}

pub fn fade_layers_at(
    xml: &str,
    ids: &[u32],
    by: f32,
    playhead_ms: Option<f64>,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    for &id in ids {
        if let Some(at) = find_layer(&events, id) {
            let key = key_time(&events, at, playhead_ms);
            change_channel_keyed(&mut events, at, "opacity", "1", key, |[a, b, c]| {
                [(a + by).clamp(0.0, 1.0), b, c]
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

/// A file from outside, to be shown by a layer or played as the song.
pub struct NewMedia {
    /// The file's name, as the person knows it.
    pub name: String,
    pub mime: String,
    /// Upper-case SHA-1 of the bytes.
    pub hash: String,
    pub size: usize,
    pub dimensions: Option<(u32, u32)>,
    pub duration_us: Option<u64>,
}

impl NewMedia {
    fn is_video(&self) -> bool {
        self.mime.starts_with("video")
    }
}

/// The URI the project knows this file by, declaring it first if need be. The
/// same bytes are declared once, and a name already taken by another file gets
/// a new one.
fn declare(events: &mut Events, media: &NewMedia) -> Result<String, ImportError> {
    let declared: Vec<(String, String)> = root_media(events)
        .into_iter()
        .filter_map(|(a, _)| element(&events[a]))
        .map(|e| {
            (
                get(e, "uri").unwrap_or_default(),
                get(e, "sig").unwrap_or_default(),
            )
        })
        .collect();
    if let Some((uri, _)) = declared
        .iter()
        .find(|(_, sig)| sig.eq_ignore_ascii_case(&media.hash))
    {
        return Ok(uri.clone());
    }
    let mut name: String = media
        .name
        .chars()
        .map(|c| if ":/\\".contains(c) { '_' } else { c })
        .collect();
    let taken = |name: &str| {
        declared
            .iter()
            .any(|(uri, _)| name_of(uri).eq_ignore_ascii_case(name))
    };
    if taken(&name) {
        name = format!("{}-{name}", &media.hash[..media.hash.len().min(8)]);
    }
    let uri = format!("amproj:{name}");
    let mut entry = BytesStart::new("media");
    let mut add = vec![
        ("uri", uri.clone()),
        ("filename", name.clone()),
        ("title", name),
        ("type", media.mime.clone()),
        ("size", media.size.to_string()),
        ("sig", media.hash.clone()),
    ];
    if let Some((w, h)) = media.dimensions {
        add.push(("width", w.to_string()));
        add.push(("height", h.to_string()));
    }
    if let Some(us) = media.duration_us {
        add.push(("duration", us.to_string()));
    }
    for (key, value) in &add {
        entry.push_attribute((*key, value.as_str()));
    }
    let at = match root_media(events).last() {
        Some(&(_, b)) => b,
        None => root(events)? + 1,
    };
    events.insert(at, Event::Empty(entry));
    Ok(uri)
}

/// Makes the layers in `ids` show this photo or video in place of what they
/// showed. Their shape, movement and effects stay. Layers that cannot show a
/// picture are left alone; the URI and how many took it are returned.
pub fn set_media(
    xml: &str,
    ids: &[u32],
    media: &NewMedia,
) -> Result<(String, (String, usize)), ImportError> {
    let mut events = read(xml)?;
    let can = |events: &Events, at: usize| {
        element(&events[at]).is_some_and(|e| matches!(tag(e).as_str(), "shape" | "image"))
    };
    if !ids
        .iter()
        .any(|&id| find_layer(&events, id).is_some_and(|at| can(&events, at)))
    {
        return Err(ImportError::Io(
            "that layer cannot show a photo or video".into(),
        ));
    }
    let uri = declare(&mut events, media)?;
    let key = if media.is_video() {
        "fillVideo"
    } else {
        "fillImage"
    };
    let mut done = 0;
    for &id in ids {
        let Some(at) = find_layer(&events, id).filter(|&at| can(&events, at)) else {
            continue;
        };
        // A layer named after its file is renamed with it.
        let renamed = element(&events[at]).is_some_and(|e| {
            let label = get(e, "label").unwrap_or_default();
            ["fillImage", "fillVideo"]
                .iter()
                .filter_map(|key| get(e, key))
                .any(|old| name_of(&old) == label)
        });
        let mut add = vec![("fillType", "media".to_string()), (key, uri.clone())];
        let mut drop = vec!["fillType", "fillImage", "fillVideo", "inTime", "outTime"];
        if renamed {
            drop.push("label");
            add.push(("label", media.name.clone()));
        }
        set_attributes(&mut events, at, &drop, &add)?;
        done += 1;
    }
    Ok((write(&events)?, (uri, done)))
}

/// An id no layer or sound of the project uses.
fn unused_id(events: &[Event<'static>]) -> u32 {
    let used: HashSet<u32> = events.iter().filter_map(id_of).collect();
    let mut last = used.iter().copied().max().unwrap_or(0);
    free_id(&used, &mut last)
}

/// Which of the layers a layer could be parented to, and in what order: those
/// beside it that would not end up under themselves, null objects first.
pub fn parent_choices(scene: &Scene, id: u32) -> Vec<u32> {
    fn siblings<'a>(layers: &'a [Layer], id: u32) -> Option<&'a [Layer]> {
        if layers.iter().any(|l| l.id == id) {
            return Some(layers);
        }
        layers.iter().find_map(|l| {
            siblings(&l.children, id).or_else(|| match &l.kind {
                am_core::scene::LayerKind::Nested(inner) => siblings(&inner.layers, id),
                _ => None,
            })
        })
    }
    let Some(beside) = siblings(&scene.layers, id) else {
        return Vec::new();
    };
    let under_it = |mut at: Option<u32>| {
        let mut steps = 0;
        while let Some(p) = at {
            if p == id {
                return true;
            }
            at = beside.iter().find(|l| l.id == p).and_then(|l| l.parent);
            steps += 1;
            if steps > 64 {
                return true;
            }
        }
        false
    };
    let mut nulls: Vec<u32> = Vec::new();
    let mut others: Vec<u32> = Vec::new();
    for layer in beside.iter().filter(|l| l.id != id && !under_it(Some(l.id))) {
        if matches!(layer.kind, am_core::scene::LayerKind::Null) {
            nulls.push(layer.id);
        } else {
            others.push(layer.id);
        }
    }
    nulls.extend(others);
    nulls
}

/// Makes `parent` (or nothing) the layer `id` is parented to, leaving the
/// layer where it is on the canvas: its own numbers change to make up for it.
/// The two have to be beside each other, and a layer cannot go under itself.
pub fn set_parent(xml: &str, id: u32, parent: Option<u32>) -> Result<String, ImportError> {
    let scene = parse_scene(xml)?;
    if let Some(p) = parent {
        if !parent_choices(&scene, id).contains(&p) {
            return Err(fail("that layer cannot go there"));
        }
    }
    let mut events = read(xml)?;
    let at = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let chain = |first: Option<u32>| -> Vec<Rest> {
        let mut out = Vec::new();
        let mut next = first;
        while let Some(layer) = next.filter(|_| out.len() < 64).and_then(|p| find(&scene.layers, p)) {
            out.push(Rest::of(layer));
            next = layer.parent;
        }
        out
    };
    let now = find(&scene.layers, id).and_then(|l| l.parent);
    if now == parent {
        return Ok(xml.to_string());
    }
    // Out from under the one it has, into the numbers of the layer above...
    keep_in_place(&mut events, at, &chain(now))?;
    // ...and in under the new one, so that it stays where it is.
    let gained = chain(parent);
    if !gained.is_empty() {
        change_channel(&mut events, at, "location", "0,0,0", |[x, y, z]| {
            let ([x, y], z) = gained
                .iter()
                .rev()
                .fold(([x, y], z), |(p, z), rest| (rest.unplace(p), z - rest.z));
            [x, y, z]
        })?;
        let shrink = gained.iter().fold([1.0f32, 1.0], |g, r| {
            [g[0] * r.scale[0], g[1] * r.scale[1]]
        });
        if shrink != [1.0, 1.0] && shrink[0].abs() > 1.0e-6 && shrink[1].abs() > 1.0e-6 {
            change_channel(&mut events, at, "scale", "1,1", |[x, y, z]| {
                [x / shrink[0], y / shrink[1], z]
            })?;
        }
        let turn: f32 = gained.iter().map(|r| r.rotation).sum();
        if turn != 0.0 {
            change_channel(&mut events, at, "rotation", "0", |[a, b, c]| [a - turn, b, c])?;
        }
    }
    match parent {
        Some(p) => set_attributes(&mut events, at, &[], &[("parent", p.to_string())])?,
        None => set_attributes(&mut events, at, &["parent"], &[])?,
    }
    write(&events)
}

/// How near two key times (fractions of a layer's window) are to be one key.
const SAME_KEY: f32 = 2.0e-4;

/// The playhead as a fraction of the layer's own window, which is how keys are
/// written. It may fall outside 0..1.
fn key_time(events: &[Event<'static>], at: usize, playhead_ms: Option<f64>) -> Option<f32> {
    let ms = playhead_ms?;
    let start = time_of(events, at, "startTime") as f64;
    let end = time_of(events, at, "endTime") as f64;
    let window = end - start;
    (window > 0.0).then(|| ((ms - start) / window) as f32)
}

fn numbers(text: &str) -> Vec<f32> {
    text.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

fn pad3(values: &[f32]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (o, v) in out.iter_mut().zip(values) {
        *o = *v;
    }
    out
}

fn written(values: [f32; 3], count: usize) -> String {
    values
        .iter()
        .take(count.clamp(1, 3))
        .map(|v| format!("{v:.6}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// A channel's keys as the file has them: where each is, and its element.
fn keys_of(events: &[Event<'static>], channel: usize) -> Vec<(usize, f32)> {
    let end = end_of(events, channel);
    (channel + 1..end)
        .filter_map(|i| {
            let e = element(&events[i])?;
            (tag(e) == "kf").then_some(())?;
            let t: f32 = get(e, "t")?.trim().parse().ok()?;
            Some((i, t))
        })
        .collect()
}

/// What the channel is at `t`, easing and all.
fn sampled(events: &[Event<'static>], channel: usize, t: f32) -> [f32; 3] {
    use am_core::easing::Easing;
    use am_core::keyframe::{Animated, Keyframe};
    let mut frames: Vec<Keyframe<[f32; 3]>> = keys_of(events, channel)
        .into_iter()
        .filter_map(|(i, time)| {
            let e = element(&events[i])?;
            let v = pad3(&numbers(&get(e, "v")?));
            let easing = get(e, "e").map_or(Easing::Linear, |s| Easing::from_serialized(&s));
            Some(Keyframe::new(time, v).with_easing(easing))
        })
        .collect();
    frames.sort_by(|a, b| a.time.total_cmp(&b.time));
    Animated::Keyframed(frames).sample(t)
}

/// How many numbers the channel writes (the first key's or the value's).
fn width_of(events: &[Event<'static>], channel: usize) -> usize {
    let end = end_of(events, channel);
    (channel..end)
        .filter_map(|i| element(&events[i]))
        .find_map(|e| get(e, if tag(e) == "kf" { "v" } else { "value" }))
        .map_or(1, |v| v.split(',').count())
}

/// Puts a key at `t` with `value` on the channel at `channel`, in its place in
/// time, or sets the one that is already there. Returns where the channel
/// element is afterwards (it opens if it was a bare value).
fn set_key(
    events: &mut Events,
    channel: usize,
    t: f32,
    value: [f32; 3],
    count: usize,
    easing: Option<&str>,
) {
    let text = written(value, count);
    let keys = keys_of(events, channel);
    if let Some(&(i, _)) = keys.iter().find(|(_, time)| (time - t).abs() < SAME_KEY) {
        if let Some(e) = element(&events[i]) {
            let mut next = BytesStart::new("kf").into_owned();
            next.push_attribute(("t", get(e, "t").unwrap_or_default().as_str()));
            next.push_attribute(("v", text.as_str()));
            if let Some(ease) = easing.map(str::to_string).or_else(|| get(e, "e")) {
                next.push_attribute(("e", ease.as_str()));
            }
            events[i] = Event::Empty(next);
        }
        return;
    }
    let mut kf = BytesStart::new("kf").into_owned();
    kf.push_attribute(("t", format!("{t:.6}").as_str()));
    kf.push_attribute(("v", text.as_str()));
    if let Some(ease) = easing {
        kf.push_attribute(("e", ease));
    }
    let before = keys.iter().find(|(_, time)| *time > t).map(|&(i, _)| i);
    match before {
        Some(i) => events.insert(i, Event::Empty(kf)),
        None => {
            let end = end_of(events, channel);
            events.insert(end - 1, Event::Empty(kf));
        }
    }
}

/// Opens a channel written as a bare value into one that holds keys, with no
/// key yet. The name of the channel is kept.
fn open_channel(events: &mut Events, channel: usize) {
    if let Event::Empty(e) = &events[channel] {
        let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
        let open = BytesStart::new(name.clone()).into_owned();
        events[channel] = Event::Start(open);
        events.insert(channel + 1, Event::End(BytesEnd::new(name)));
    }
}

/// Like `change_channel`, except that with a key time and a channel that
/// already holds keys, it puts the changed value in a key at that time (what
/// it was there, easing and all, plus the change) and leaves the others be.
fn change_channel_keyed(
    events: &mut Events,
    layer: usize,
    channel: &'static str,
    resting: &str,
    key_at: Option<f32>,
    change: impl Fn([f32; 3]) -> [f32; 3],
) -> Result<(), ImportError> {
    if let Some(t) = key_at {
        let transform = children(events, layer, "transform").first().map(|&(a, _)| a);
        let at = transform.and_then(|tf| children(events, tf, channel).first().map(|&(a, _)| a));
        if let Some(at) = at.filter(|&at| !keys_of(events, at).is_empty()) {
            let count = width_of(events, at);
            let now = sampled(events, at, t);
            set_key(events, at, t, change(now), count, None);
            return Ok(());
        }
    }
    change_channel(events, layer, channel, resting, change)
}

/// The channels a key can be put on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Position,
    Size,
    Turn,
    Opacity,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Channel::Position => "location",
            Channel::Size => "scale",
            Channel::Turn => "rotation",
            Channel::Opacity => "opacity",
        }
    }

    fn resting(self) -> &'static str {
        match self {
            Channel::Position => "0,0,0",
            Channel::Size => "1,1",
            Channel::Turn => "0",
            Channel::Opacity => "1",
        }
    }
}

/// Where a layer's channel stands at the playhead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyState {
    /// One value all the way through.
    Still,
    /// Has keys, but none at the playhead.
    Animated,
    /// A key sits at the playhead.
    Keyed,
}

/// The easings a key can be given, in the order the button steps through them.
pub const EASINGS: [(&str, &str); 4] = [
    ("linear", "Linear"),
    ("cubicBezier 0.42 0 1 1", "Ease in"),
    ("cubicBezier 0 0 0.58 1", "Ease out"),
    ("cubicBezier 0.42 0 0.58 1", "Ease in and out"),
];

fn channel_at(events: &[Event<'static>], layer: usize, channel: Channel) -> Option<usize> {
    let transform = children(events, layer, "transform").first().map(|&(a, _)| a)?;
    children(events, transform, channel.name()).first().map(|&(a, _)| a)
}

/// Whether a key sits at `playhead_ms` (within `reach_ms`) on a layer's channel.
pub fn key_state(xml: &str, id: u32, channel: Channel, playhead_ms: f64, reach_ms: f64) -> KeyState {
    let Ok(events) = read(xml) else {
        return KeyState::Still;
    };
    let Some(layer) = find_layer(&events, id) else {
        return KeyState::Still;
    };
    let Some(at) = channel_at(&events, layer, channel) else {
        return KeyState::Still;
    };
    let keys = keys_of(&events, at);
    if keys.is_empty() {
        return KeyState::Still;
    }
    let window = (time_of(&events, layer, "endTime") - time_of(&events, layer, "startTime")) as f64;
    let (Some(t), true) = (key_time(&events, layer, Some(playhead_ms)), window > 0.0) else {
        return KeyState::Animated;
    };
    let reach = (reach_ms / window) as f32;
    if keys.iter().any(|(_, k)| (k - t).abs() <= reach.max(SAME_KEY)) {
        KeyState::Keyed
    } else {
        KeyState::Animated
    }
}

/// Puts a key at the playhead on a channel, as it is there now, or takes the
/// one that is there off (the last one off leaves its value as the channel's
/// only value). Returns whether a key was put down.
pub fn toggle_key(
    xml: &str,
    id: u32,
    channel: Channel,
    playhead_ms: f64,
    reach_ms: f64,
) -> Result<(String, bool), ImportError> {
    let mut events = read(xml)?;
    let layer = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let t = key_time(&events, layer, Some(playhead_ms)).ok_or_else(|| fail("that layer has no length"))?;
    if !(-0.0001..=1.0001).contains(&t) {
        return Err(fail("the playhead is outside this layer"));
    }
    let window = (time_of(&events, layer, "endTime") - time_of(&events, layer, "startTime")) as f32;
    let reach = (reach_ms as f32 / window).max(SAME_KEY);
    let name = channel.name();
    let at = match channel_at(&events, layer, channel) {
        Some(at) => at,
        None => {
            let transform = child_or_add(&mut events, layer, "transform");
            let mut bare = BytesStart::new(name).into_owned();
            bare.push_attribute(("value", channel.resting()));
            let end = end_of(&events, transform);
            events.insert(end - 1, Event::Empty(bare));
            end - 1
        }
    };
    let keys = keys_of(&events, at);
    if let Some(&(i, _)) = keys.iter().find(|(_, k)| (k - t).abs() <= reach) {
        let value = element(&events[i]).and_then(|e| get(e, "v")).unwrap_or_default();
        events.remove(i);
        if keys.len() == 1 {
            // Nothing left to animate: the channel goes back to one value.
            let end = end_of(&events, at);
            events.drain(at..end);
            let mut bare = BytesStart::new(name).into_owned();
            bare.push_attribute(("value", value.as_str()));
            events.insert(at, Event::Empty(bare));
        }
        return Ok((write(&events)?, false));
    }
    let (value, count) = if keys.is_empty() {
        let text = element(&events[at])
            .and_then(|e| get(e, "value"))
            .unwrap_or_else(|| channel.resting().to_string());
        let n = numbers(&text);
        (pad3(&n), n.len().max(1))
    } else {
        (sampled(&events, at, t), width_of(&events, at))
    };
    open_channel(&mut events, at);
    if let Event::Start(e) = &events[at] {
        let next = with_attributes(e, &["value"], |_, _| None, &[])?;
        events[at] = Event::Start(next);
    }
    set_key(&mut events, at, t, value, count, None);
    Ok((write(&events)?, true))
}

/// Gives the key at the playhead the next easing in `EASINGS` after the one
/// it has: how the motion reaches that key from the one before it. Returns its name, or `None` where there is no key.
pub fn step_easing(
    xml: &str,
    id: u32,
    channels: &[Channel],
    playhead_ms: f64,
    reach_ms: f64,
) -> Result<(String, Option<&'static str>), ImportError> {
    let mut events = read(xml)?;
    let layer = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let Some(t) = key_time(&events, layer, Some(playhead_ms)) else {
        return Ok((xml.to_string(), None));
    };
    let window = (time_of(&events, layer, "endTime") - time_of(&events, layer, "startTime")) as f32;
    let reach = (reach_ms as f32 / window).max(SAME_KEY);
    let mut named = None;
    let mut next_name: Option<&'static str> = None;
    for &channel in channels {
        let Some(at) = channel_at(&events, layer, channel) else {
            continue;
        };
        let Some(&(i, _)) = keys_of(&events, at).iter().find(|(_, k)| (k - t).abs() <= reach) else {
            continue;
        };
        let Some(e) = element(&events[i]) else { continue };
        if next_name.is_none() {
            let now = get(e, "e").unwrap_or_else(|| "linear".into());
            let at_now = EASINGS.iter().position(|(s, _)| *s == now.trim()).unwrap_or(0);
            next_name = Some(EASINGS[(at_now + 1) % EASINGS.len()].0);
        }
        let ease = next_name.unwrap_or("linear");
        let next = with_attributes(e, &["e"], |_, _| None, &[("e", ease.to_string())])?;
        events[i] = Event::Empty(next);
        named = EASINGS.iter().find(|(s, _)| *s == ease).map(|(_, n)| *n);
    }
    Ok((write(&events)?, named))
}

/// Makes sure the layer at `at` has an open and a close, so it can hold things.
fn open_layer(events: &mut Events, at: usize) {
    if let Event::Empty(e) = &events[at] {
        let open = e.clone();
        let close = String::from_utf8_lossy(open.name().as_ref()).into_owned();
        events[at] = Event::Start(open);
        events.insert(at + 1, Event::End(BytesEnd::new(close)));
    }
}

fn property_event(name: &str, kind: &str, value: &str) -> Event<'static> {
    let mut property = BytesStart::new("property").into_owned();
    for (key, v) in [("name", name), ("type", kind), ("value", value)] {
        property.push_attribute((key, v));
    }
    Event::Empty(property)
}

/// Puts an effect last on a layer's list, with these settings
/// (`name`, `float`/`int`/`bool`, value) as they start out.
pub fn add_effect(
    xml: &str,
    layer: u32,
    effect: &str,
    settings: &[(&str, &str, String)],
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let at = find_layer(&events, layer).ok_or_else(|| fail("that layer is gone"))?;
    open_layer(&mut events, at);
    let end = end_of(&events, at);
    let mut open = BytesStart::new("effect").into_owned();
    open.push_attribute(("id", effect));
    open.push_attribute(("locallyApplied", "true"));
    let mut body: Events = Vec::new();
    if settings.is_empty() {
        body.push(Event::Empty(open));
    } else {
        body.push(Event::Start(open));
        for (name, kind, value) in settings {
            body.push(property_event(name, kind, value));
        }
        body.push(Event::End(BytesEnd::new("effect")));
    }
    events.splice(end - 1..end - 1, body);
    write(&events)
}

/// Takes the `index`th effect off a layer.
pub fn remove_effect(xml: &str, layer: u32, index: usize) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let at = find_layer(&events, layer).ok_or_else(|| fail("that layer is gone"))?;
    let &(a, b) = children(&events, at, "effect")
        .get(index)
        .ok_or_else(|| fail("that effect is gone"))?;
    events.drain(a..b);
    write(&events)
}

/// Sets one setting of the `index`th effect to a value that stays the same
/// through the layer (any keys it had are gone), adding the setting if the
/// effect did not have it.
pub fn set_effect_value(
    xml: &str,
    layer: u32,
    index: usize,
    name: &str,
    kind: &str,
    value: &str,
) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let at = find_layer(&events, layer).ok_or_else(|| fail("that layer is gone"))?;
    let &(a, b) = children(&events, at, "effect")
        .get(index)
        .ok_or_else(|| fail("that effect is gone"))?;
    let existing = children(&events, a, "property")
        .into_iter()
        .find(|&(p, _)| element(&events[p]).and_then(|e| get(e, "name")).as_deref() == Some(name));
    match existing {
        Some((p, q)) => {
            let ty = element(&events[p])
                .and_then(|e| get(e, "type"))
                .unwrap_or_else(|| kind.to_string());
            events.splice(p..q, [property_event(name, &ty, value)]);
        }
        None => {
            open_layer(&mut events, a);
            let end = end_of(&events, a);
            let _ = b;
            events.splice(end - 1..end - 1, [property_event(name, kind, value)]);
        }
    }
    write(&events)
}

/// Puts layers that sit side by side in one group, in the place of the
/// topmost of them and in the order they had. A group starts out doing nothing
/// to what it holds, so nothing moves. Layers that had a parent outside the
/// group, or were the parent of one outside it, are let go of it (they stay
/// where they are). Returns the group's id.
pub fn group_layers(xml: &str, ids: &[u32]) -> Result<(String, u32), ImportError> {
    if ids.len() < 2 {
        return Err(fail("pick two or more layers to group"));
    }
    let mut xml = xml.to_string();
    // Parents may not reach across the edge of a group.
    let scene = parse_scene(&xml)?;
    let mut loose: Vec<u32> = Vec::new();
    for layer in scene.all_layers() {
        let in_it = ids.contains(&layer.id);
        if let Some(p) = layer.parent {
            if in_it != ids.contains(&p) {
                loose.push(layer.id);
            }
        }
    }
    for id in loose {
        xml = set_parent(&xml, id, None)?;
    }
    let mut events = read(&xml)?;
    let found = ranges(&events, ids);
    if found.len() != ids.len() {
        return Err(fail("a layer cannot go into a group that holds it"));
    }
    let place = container(&events, found[0].0)?;
    if found.iter().any(|&(a, ..)| container(&events, a).ok() != Some(place)) {
        return Err(fail("those layers are in different places: pick ones that sit together"));
    }
    let start = found.iter().map(|&(a, ..)| time_of(&events, a, "startTime")).min().unwrap_or(0);
    let end = found.iter().map(|&(a, ..)| time_of(&events, a, "endTime")).max().unwrap_or(start + 1);
    let id = unused_id(&events);
    let top = found.last().map(|&(a, ..)| a).unwrap_or(0);
    let mut inside: Events = Vec::new();
    let mut before_top = 0;
    for &(a, b, _) in &found {
        inside.extend(events[a..b].iter().cloned());
        if a < top {
            before_top += b - a;
        }
    }
    for &(a, b, _) in found.iter().rev() {
        events.drain(a..b);
    }
    let mut open = BytesStart::new("group").into_owned();
    for (k, v) in [
        ("id", id.to_string()),
        ("label", "Group".to_string()),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
    ] {
        open.push_attribute((k, v.as_str()));
    }
    let mut body = vec![Event::Start(open)];
    body.extend(inside);
    body.push(Event::End(BytesEnd::new("group")));
    events.splice(top - before_top..top - before_top, body);
    Ok((write(&events)?, id))
}

/// Takes a group apart: what it held goes into its place, each layer where it
/// was on the canvas. A group with effects of its own cannot be taken apart,
/// since they would go with it.
pub fn ungroup_layer(xml: &str, id: u32) -> Result<(String, Vec<u32>), ImportError> {
    let scene = parse_scene(xml)?;
    let group = find(&scene.layers, id)
        .filter(|l| matches!(l.kind, am_core::scene::LayerKind::Group))
        .ok_or_else(|| fail("that is not a group"))?;
    if !group.effects.is_empty() {
        return Err(fail("take the effects off the group first"));
    }
    let rest = Rest::of(group);
    let mut events = read(xml)?;
    let at = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let mut held: Vec<(usize, usize)> = LAYER_TAGS
        .iter()
        .flat_map(|name| children(&events, at, name))
        .collect();
    held.sort();
    let ids: Vec<u32> = held.iter().filter_map(|&(a, _)| id_of(&events[a])).collect();
    // Last first, so that what is added to one layer does not move the places
    // of the ones still to come.
    for &(a, _) in held.iter().rev() {
        keep_in_place(&mut events, a, &[rest])?;
    }
    // Recompute: keep_in_place may have opened or added elements.
    let at = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let end = end_of(&events, at);
    let mut kept: Events = Vec::new();
    let mut spans: Vec<(usize, usize)> = LAYER_TAGS
        .iter()
        .flat_map(|name| children(&events, at, name))
        .collect();
    spans.sort();
    for (a, b) in spans {
        kept.extend(events[a..b].iter().cloned());
    }
    events.splice(at..end, kept);
    // Whatever named the group as its parent has nothing to name now.
    for i in layer_starts(&events) {
        let parent = element(&events[i])
            .and_then(|e| get(e, "parent"))
            .and_then(|v| layer_id(&v));
        if parent == Some(id) {
            set_attributes(&mut events, i, &["parent"], &[])?;
        }
    }
    Ok((write(&events)?, ids))
}

/// Turns a text layer into a group with a shape for every piece of ink in it.
/// `pieces` are the letters' outlines in the layer's own space. The group keeps
/// the layer's id, place, time, parent and effects; each shape takes its fill.
/// What stays behind is the words themselves: they are now drawings.
pub fn text_to_shapes(xml: &str, id: u32, pieces: &[Vec<[f32; 2]>]) -> Result<(String, usize), ImportError> {
    let pieces: Vec<&Vec<[f32; 2]>> = pieces.iter().filter(|p| p.len() >= 3).collect();
    if pieces.is_empty() {
        return Err(fail("there are no letters to turn into shapes"));
    }
    let mut events = read(xml)?;
    let at = find_layer(&events, id).ok_or_else(|| fail("that layer is gone"))?;
    let Some(text) = element(&events[at]).filter(|e| tag(e) == "text").cloned() else {
        return Err(fail("that is not a text layer"));
    };
    let end = end_of(&events, at);
    let first = unused_id(&events);

    // What the group takes from the text layer, and what the shapes do.
    let mut group = BytesStart::new("group").into_owned();
    for attribute in text.attributes().flatten() {
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        if ["font", "size", "wrapWidth", "align", "fillType", "s"].contains(&key.as_str()) {
            continue;
        }
        group.push_attribute((key.as_str(), String::from_utf8_lossy(&attribute.value).as_ref()));
    }
    let fill_type = get(&text, "fillType").unwrap_or_else(|| "color".into());
    let (start, finish) = (get(&text, "startTime").unwrap_or_default(), get(&text, "endTime").unwrap_or_default());

    let mut keep: Events = Vec::new();
    let mut fills: Events = Vec::new();
    let mut i = at + 1;
    while i + 1 < end {
        let next = end_of(&events, i);
        let name = element(&events[i]).map(tag).unwrap_or_default();
        match name.as_str() {
            "content" => {}
            "fillColor" | "gradient" => fills.extend(events[i..next].iter().cloned()),
            _ => keep.extend(events[i..next].iter().cloned()),
        }
        i = next;
    }
    let mut body: Events = vec![Event::Start(group)];
    body.extend(keep);
    let mut used = first;
    for piece in &pieces {
        let mut shape = BytesStart::new("shape").into_owned();
        for (k, v) in [
            ("id", used.to_string()),
            ("label", "Letter".to_string()),
            ("startTime", start.clone()),
            ("endTime", finish.clone()),
            ("fillType", fill_type.clone()),
        ] {
            shape.push_attribute((k, v.as_str()));
        }
        let mut d = String::new();
        for (n, p) in piece.iter().enumerate() {
            d.push_str(&format!("{}{:.2} {:.2}", if n == 0 { "M " } else { "L " }, p[0], p[1]));
        }
        d.push('Z');
        let mut path = BytesStart::new("path").into_owned();
        path.push_attribute(("d", d.as_str()));
        body.push(Event::Start(shape));
        body.extend(fills.iter().cloned());
        body.push(Event::Empty(path));
        body.push(Event::End(BytesEnd::new("shape")));
        used += 1;
    }
    body.push(Event::End(BytesEnd::new("group")));
    events.splice(at..end, body);
    Ok((write(&events)?, pieces.len()))
}

/// What a new layer can be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NewLayer {
    Rectangle,
    Rounded,
    Ellipse,
    Triangle,
    Star,
    Hexagon,
    Null,
}

impl NewLayer {
    pub const ALL: [NewLayer; 7] = [
        NewLayer::Rectangle,
        NewLayer::Rounded,
        NewLayer::Ellipse,
        NewLayer::Triangle,
        NewLayer::Star,
        NewLayer::Hexagon,
        NewLayer::Null,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NewLayer::Rectangle => "Rectangle",
            NewLayer::Rounded => "Rounded rectangle",
            NewLayer::Ellipse => "Ellipse",
            NewLayer::Triangle => "Triangle",
            NewLayer::Star => "Star",
            NewLayer::Hexagon => "Hexagon",
            NewLayer::Null => "Null object",
        }
    }

    /// A closed outline `radius` big around the origin, for the shapes drawn
    /// as a path.
    fn outline(self, radius: f32) -> Option<String> {
        let ring = |points: usize, turn: f32, spike: Option<f32>| -> String {
            let n = points * if spike.is_some() { 2 } else { 1 };
            let mut d = String::new();
            for i in 0..n {
                let angle = turn + std::f32::consts::TAU * i as f32 / n as f32;
                let r = match spike {
                    Some(inner) if i % 2 == 1 => radius * inner,
                    _ => radius,
                };
                let (x, y) = (r * angle.cos(), r * angle.sin());
                d.push_str(&format!("{}{x:.2} {y:.2}", if i == 0 { "M " } else { "L " }));
            }
            d.push('Z');
            d
        };
        let up = -std::f32::consts::FRAC_PI_2;
        match self {
            NewLayer::Ellipse => Some(ring(48, 0.0, None)),
            NewLayer::Triangle => Some(ring(3, up, None)),
            NewLayer::Star => Some(ring(5, up, Some(0.42))),
            NewLayer::Hexagon => Some(ring(6, 0.0, None)),
            _ => None,
        }
    }
}

/// A new layer on top, centred, a fifth of the canvas across. Returns its id.
pub fn add_layer(
    xml: &str,
    kind: NewLayer,
    (start, end): (i64, i64),
) -> Result<(String, u32), ImportError> {
    if kind == NewLayer::Rectangle {
        return add_shape_layer(xml, (start, end));
    }
    let mut events = read(xml)?;
    let scene = parse_scene(xml)?;
    let id = unused_id(&events);
    let side = scene.width.min(scene.height) / 5.0;
    let place = format!("{},{},0", scene.width / 2.0, scene.height / 2.0);
    let tag_name = if kind == NewLayer::Null { "nullobj" } else { "shape" };

    let mut layer = BytesStart::new(tag_name);
    let mut attributes = vec![
        ("id", id.to_string()),
        ("label", kind.label().to_string()),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
    ];
    match kind {
        NewLayer::Null => {}
        NewLayer::Rounded => {
            attributes.push(("fillType", "color".to_string()));
            attributes.push(("s", ".roundrect".to_string()));
        }
        _ => attributes.push(("fillType", "color".to_string())),
    }
    for (name, value) in &attributes {
        layer.push_attribute((*name, value.as_str()));
    }
    let mut location = BytesStart::new("location");
    location.push_attribute(("value", place.as_str()));
    let mut body = vec![
        Event::Start(layer),
        Event::Start(BytesStart::new("transform")),
        Event::Empty(location),
        Event::End(BytesEnd::new("transform")),
    ];
    if kind != NewLayer::Null {
        let mut fill = BytesStart::new("fillColor");
        fill.push_attribute(("value", "#FF3B82F6"));
        body.push(Event::Empty(fill));
    }
    if kind == NewLayer::Rounded {
        let size = format!("{},{}", side / 2.0, side / 2.0);
        let radius = format!("{}", side / 8.0);
        for (name, ty, value) in [("size", "vec2", size.as_str()), ("cornerRadius", "float", radius.as_str())] {
            let mut property = BytesStart::new("property");
            for (key, v) in [("name", name), ("type", ty), ("value", value)] {
                property.push_attribute((key, v));
            }
            body.push(Event::Empty(property));
        }
    }
    if let Some(d) = kind.outline(side / 2.0) {
        let mut path = BytesStart::new("path");
        path.push_attribute(("d", d.as_str()));
        body.push(Event::Empty(path));
    }
    body.push(Event::End(BytesEnd::new(tag_name)));
    append_to_scene(&mut events, body)?;
    Ok((write(&events)?, id))
}

/// Puts an element in as the last thing in the scene: on top of the layers.
fn append_to_scene(events: &mut Events, element: Events) -> Result<(), ImportError> {
    let scene = root(events)?;
    let at = end_of(events, scene) - 1;
    events.splice(at..at, element);
    Ok(())
}

/// Puts a bookmark (a beat marker) at `at` ms, or takes away the one that is
/// already within `reach` ms of it. True when one was put, false when one went.
pub fn toggle_bookmark(xml: &str, at: i64, reach: i64) -> Result<(String, bool), ImportError> {
    let mut events = read(xml)?;
    let scene = root(&events)?;
    let near = children(&events, scene, "bookmark")
        .into_iter()
        .filter_map(|(a, b)| {
            let t = element(&events[a]).and_then(|e| get(e, "t"))?.trim().parse::<f64>().ok()?;
            let gap = (t - at as f64).abs();
            (gap <= reach as f64).then_some((gap, a, b))
        })
        .min_by(|x, y| x.0.total_cmp(&y.0));
    let added = match near {
        Some((_, a, b)) => {
            events.drain(a..b);
            false
        }
        None => {
            let mut mark = BytesStart::new("bookmark");
            mark.push_attribute(("t", at.max(0).to_string().as_str()));
            append_to_scene(&mut events, vec![Event::Empty(mark)])?;
            true
        }
    };
    write(&events).map(|xml| (xml, added))
}

/// Sets how long the project runs, in milliseconds.
pub fn set_total_time(xml: &str, ms: i64) -> Result<String, ImportError> {
    let mut events = read(xml)?;
    let at = root(&events)?;
    set_attributes(&mut events, at, &["totalTime"], &[("totalTime", ms.max(1).to_string())])?;
    write(&events)
}

/// A new layer on top showing this photo or video, centred and as large as
/// fits, from `start` to `end`. Returns its id and URI.
pub fn add_media_layer(
    xml: &str,
    media: &NewMedia,
    (start, end): (i64, i64),
) -> Result<(String, (u32, String)), ImportError> {
    let mut events = read(xml)?;
    let scene = parse_scene(xml)?;
    let uri = declare(&mut events, media)?;
    let id = unused_id(&events);

    let (w, h) = media
        .dimensions
        .filter(|&(w, h)| w > 0 && h > 0)
        .map_or((scene.width, scene.height), |(w, h)| (w as f32, h as f32));
    let fit = (scene.width / w).min(scene.height / h);
    // A rectangle's size is written as half its width and height.
    let size = format!("{},{}", w * fit / 2.0, h * fit / 2.0);
    let place = format!("{},{},0", scene.width / 2.0, scene.height / 2.0);

    let mut shape = BytesStart::new("shape");
    let key = if media.is_video() {
        "fillVideo"
    } else {
        "fillImage"
    };
    for (name, value) in [
        ("id", id.to_string()),
        ("label", media.name.clone()),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
        ("fillType", "media".to_string()),
        (key, uri.clone()),
        ("mediaFillMode", "fill".to_string()),
        ("s", ".rect".to_string()),
    ] {
        shape.push_attribute((name, value.as_str()));
    }
    let mut location = BytesStart::new("location");
    location.push_attribute(("value", place.as_str()));
    let mut property = BytesStart::new("property");
    for (name, value) in [("name", "size"), ("type", "vec2"), ("value", size.as_str())] {
        property.push_attribute((name, value));
    }
    append_to_scene(
        &mut events,
        vec![
            Event::Start(shape),
            Event::Start(BytesStart::new("transform")),
            Event::Empty(location),
            Event::End(BytesEnd::new("transform")),
            Event::Empty(property),
            Event::End(BytesEnd::new("shape")),
        ],
    )?;
    Ok((write(&events)?, (id, uri)))
}

/// A new text layer on top, centred, from `start` to `end`. The words are
/// drawn in black on a light background and in white on a dark one, so what was
/// just added is not invisible. Returns its id.
pub fn add_text_layer(
    xml: &str,
    words: &str,
    (start, end): (i64, i64),
) -> Result<(String, u32), ImportError> {
    let mut events = read(xml)?;
    let scene = parse_scene(xml)?;
    let id = unused_id(&events);
    let bg = scene.bg_color;
    let light = 0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b > 0.5;
    let ink = if light { "#FF000000" } else { "#FFFFFFFF" };
    let place = format!("{},{}", scene.width / 2.0, scene.height / 2.0);

    let mut text = BytesStart::new("text");
    for (name, value) in [
        ("id", id.to_string()),
        ("label", words.to_string()),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
        ("fillType", "color".to_string()),
        ("size", "18.0".to_string()),
    ] {
        text.push_attribute((name, value.as_str()));
    }
    let mut location = BytesStart::new("location");
    location.push_attribute(("value", place.as_str()));
    let mut fill = BytesStart::new("fillColor");
    fill.push_attribute(("value", ink));
    append_to_scene(
        &mut events,
        vec![
            Event::Start(text),
            Event::Start(BytesStart::new("transform")),
            Event::Empty(location),
            Event::End(BytesEnd::new("transform")),
            Event::Empty(fill),
            Event::Start(BytesStart::new("content")),
            Event::Text(BytesText::new(words).into_owned()),
            Event::End(BytesEnd::new("content")),
            Event::End(BytesEnd::new("text")),
        ],
    )?;
    Ok((write(&events)?, id))
}

/// A new rectangle on top, centred, a fifth of the canvas wide. Returns its id.
pub fn add_shape_layer(xml: &str, (start, end): (i64, i64)) -> Result<(String, u32), ImportError> {
    let mut events = read(xml)?;
    let scene = parse_scene(xml)?;
    let id = unused_id(&events);
    let side = scene.width.min(scene.height) / 5.0;
    // A rectangle's size is written as half its width and height.
    let size = format!("{},{}", side / 2.0, side / 2.0);
    let place = format!("{},{},0", scene.width / 2.0, scene.height / 2.0);

    let mut shape = BytesStart::new("shape");
    for (name, value) in [
        ("id", id.to_string()),
        ("label", "Rectangle".to_string()),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
        ("fillType", "color".to_string()),
        ("s", ".rect".to_string()),
    ] {
        shape.push_attribute((name, value.as_str()));
    }
    let mut location = BytesStart::new("location");
    location.push_attribute(("value", place.as_str()));
    let mut fill = BytesStart::new("fillColor");
    fill.push_attribute(("value", "#FF3B82F6"));
    let mut property = BytesStart::new("property");
    for (name, value) in [("name", "size"), ("type", "vec2"), ("value", size.as_str())] {
        property.push_attribute((name, value));
    }
    append_to_scene(
        &mut events,
        vec![
            Event::Start(shape),
            Event::Start(BytesStart::new("transform")),
            Event::Empty(location),
            Event::End(BytesEnd::new("transform")),
            Event::Empty(fill),
            Event::Empty(property),
            Event::End(BytesEnd::new("shape")),
        ],
    )?;
    Ok((write(&events)?, id))
}

/// Makes this file the project's song: in place of the one it has, keeping
/// where that one starts, or as a new one for the whole project.
pub fn set_song(xml: &str, media: &NewMedia) -> Result<(String, String), ImportError> {
    let mut events = read(xml)?;
    let scene = parse_scene(xml)?;
    let uri = declare(&mut events, media)?;
    let at = root(&events)?;
    match children(&events, at, "audio").first() {
        Some(&(a, _)) => set_attributes(
            &mut events,
            a,
            &["src", "inTime", "outTime"],
            &[("src", uri.clone())],
        )?,
        None => {
            let mut audio = BytesStart::new("audio");
            for (name, value) in [
                ("id", unused_id(&events).to_string()),
                ("startTime", "0".to_string()),
                ("endTime", scene.total_time_ms.to_string()),
                ("src", uri.clone()),
            ] {
                audio.push_attribute((name, value.as_str()));
            }
            append_to_scene(&mut events, vec![Event::Empty(audio)])?;
        }
    }
    Ok((write(&events)?, uri))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_projects_length_can_be_set() {
        let xml = r##"<scene width="1080" height="1920" fps="30" totalTime="2000" bgcolor="#FFFFFFFF"></scene>"##;
        let xml = set_total_time(xml, 8500).unwrap();
        assert_eq!(parse_scene(&xml).unwrap().total_time_ms, 8500);
    }

    #[test]
    fn text_and_shapes_can_be_added_to_an_empty_project() {
        let xml = r##"<scene width="1080" height="1920" fps="30" totalTime="5000" bgcolor="#FFFFFFFF"></scene>"##;
        let (xml, text) = add_text_layer(xml, "Hi & <you>", (0, 5000)).expect("text");
        let (xml, shape) = add_shape_layer(&xml, (1000, 3000)).expect("shape");
        assert_ne!(text, shape);
        let scene = parse_scene(&xml).expect("still parses");
        let layers = scene.all_layers();
        assert_eq!(layers.len(), 2);
        let words = layers.iter().find_map(|l| match &l.kind {
            am_core::scene::LayerKind::Text(t) => Some(t.content.clone()),
            _ => None,
        });
        assert_eq!(words.as_deref(), Some("Hi & <you>"));
        // A white page gets black words.
        assert!(xml.contains("#FF000000"));
        let shape = layers.iter().find(|l| l.id == shape).expect("shape layer");
        assert_eq!((shape.start_time, shape.end_time), (1000, 3000));
    }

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

    const TIMED: &str = r##"<scene width="100" height="100" totalTime="4000" fps="30">
  <shape id="1" label="a" startTime="1000" endTime="3000" fillType="color" s=".rect">
    <transform><location><kf t="-0.5" v="0,0,0"/><kf t="0.5" v="10,0,0"/><kf t="1" v="20,0,0"/></location></transform>
    <effect id="fx.one"><property name="p" type="float"><kf t="0" v="1"/><kf t="1" v="3"/></property></effect>
  </shape>
  <group id="2" label="g" startTime="0" endTime="4000">
    <transform><rotation><kf t="0.25" v="90"/></rotation></transform>
    <shape id="3" startTime="500" endTime="1500" fillType="color" s=".rect">
      <transform><opacity><kf t="0.5" v="0.25"/></opacity></transform>
    </shape>
  </group>
  <embedScene id="4" startTime="1000" endTime="2000" inTime="100" outTime="1100">
    <scene width="10" height="10" totalTime="5000"><shape id="9" startTime="0" endTime="500" s=".rect"/></scene>
  </embedScene>
</scene>"##;

    /// The scene second each rotation, position and effect key of a layer sits on.
    fn key_times(layer: &am_core::scene::Layer) -> Vec<i64> {
        let mut out: Vec<i64> = layer
            .transform
            .location
            .keyframes()
            .iter()
            .map(|k| layer.keyframe_ms(k.time).round() as i64)
            .collect();
        for k in layer.transform.rotation.keyframes() {
            out.push(layer.keyframe_ms(k.time).round() as i64);
        }
        for effect in &layer.effects {
            if let Some(am_core::scene::PropValue::Float(a)) = effect.prop("p") {
                out.extend(
                    a.keyframes()
                        .iter()
                        .map(|k| layer.keyframe_ms(k.time).round() as i64),
                );
            }
        }
        out
    }

    #[test]
    fn a_split_layer_is_two_that_meet_at_the_cut_and_keep_their_keys() {
        let before = parse_scene(TIMED).unwrap();
        let (xml, second) = split_layer(TIMED, 1, 2000).unwrap();
        let after = parse_scene(&xml).unwrap();
        let find = |id: u32| after.all_layers().into_iter().find(|l| l.id == id).unwrap().clone();
        let (a, b) = (find(1), find(second));
        assert_ne!(second, 1);
        assert_eq!((a.start_time, a.end_time), (1000, 2000));
        assert_eq!((b.start_time, b.end_time), (2000, 3000));
        // Each half still has every key at the second it was at.
        assert_eq!(key_times(&a), key_times(&before.layers[0]));
        assert_eq!(key_times(&b), key_times(&before.layers[0]));

        // A precomposition's second half carries on from where the first stops.
        let (xml, second) = split_layer(TIMED, 4, 1500).unwrap();
        let after = parse_scene(&xml).unwrap();
        let nested = after.all_layers().into_iter().find(|l| l.id == second).unwrap().clone();
        assert_eq!((nested.start_time, nested.end_time, nested.in_time), (1500, 2000, 600));

        // A cut outside the layer, or on its edge, is refused.
        assert!(split_layer(TIMED, 1, 1000).is_err());
        assert!(split_layer(TIMED, 1, 3500).is_err());
    }

    #[test]
    fn new_layers_of_each_kind_are_put_on_top_and_read_back() {
        let scene = parse_scene(TIMED).unwrap();
        let before = scene.layers.len();
        let mut xml = TIMED.to_string();
        for kind in NewLayer::ALL {
            let (next, id) = add_layer(&xml, kind, (0, 4000)).unwrap();
            xml = next;
            let scene = parse_scene(&xml).unwrap();
            let layer = scene.all_layers().into_iter().find(|l| l.id == id).unwrap().clone();
            assert_eq!(layer.label, kind.label());
            assert_eq!(layer.hidden, false);
            match kind {
                NewLayer::Null => assert!(matches!(layer.kind, am_core::scene::LayerKind::Null)),
                NewLayer::Rectangle | NewLayer::Rounded => {
                    assert!(layer.shape_size.is_some(), "{kind:?}");
                    assert_eq!(layer.shape_ref.as_deref(), Some(if kind == NewLayer::Rounded { ".roundrect" } else { ".rect" }));
                }
                _ => {
                    // Drawn as a path that closes on itself.
                    let poly = am_core::path::parse(layer.path.as_deref().expect("a path")).unwrap();
                    assert!(poly.closed && poly.points.len() >= 3, "{kind:?}");
                }
            }
        }
        assert_eq!(parse_scene(&xml).unwrap().layers.len(), before + NewLayer::ALL.len());
    }

    #[test]
    fn a_layer_goes_under_a_null_and_stays_where_it_was_on_the_canvas() {
        let xml = r##"<scene width="1000" height="1000" totalTime="4000" fps="30">
  <shape id="1" startTime="0" endTime="4000" fillType="color" s=".rect">
    <transform><location value="600,500,0"/></transform>
  </shape>
  <nullobj id="2" startTime="0" endTime="4000">
    <transform><location value="500,500,0"/><scale value="2,2"/></transform>
  </nullobj>
</scene>"##;
        let scene = parse_scene(xml).unwrap();
        assert_eq!(parent_choices(&scene, 1), vec![2]);
        assert_eq!(parent_choices(&scene, 2), vec![1]);
        let under = set_parent(xml, 1, Some(2)).unwrap();
        let moved = parse_scene(&under).unwrap();
        let child = moved.all_layers().into_iter().find(|l| l.id == 1).unwrap().clone();
        assert_eq!(child.parent, Some(2));
        // Its own numbers make up for the null: 100 further, at twice the size.
        let at = child.transform.location.sample(0.0);
        assert!((at[0] - 50.0).abs() < 0.01 && at[1].abs() < 0.01, "{at:?}");
        let size = child.transform.scale.sample(0.0);
        assert!((size[0] - 0.5).abs() < 0.001, "{size:?}");
        // Out again, and it is back where it started.
        let out = set_parent(&under, 1, None).unwrap();
        let back = parse_scene(&out).unwrap();
        let child = back.all_layers().into_iter().find(|l| l.id == 1).unwrap().clone();
        assert_eq!(child.parent, None);
        let at = child.transform.location.sample(0.0);
        assert!((at[0] - 600.0).abs() < 0.01 && (at[1] - 500.0).abs() < 0.01, "{at:?}");
        // Not under itself, nor under what is under it.
        assert!(set_parent(&under, 2, Some(1)).is_err());
        assert!(set_parent(xml, 1, Some(1)).is_err());
    }

    #[test]
    fn an_effect_is_added_changed_and_taken_off_again() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color" s=".rect"/>
</scene>"##;
        let with = add_effect(xml, 1, "com.alightcreative.effects.blur", &[("amount", "float", "0".to_string())]).unwrap();
        let with = add_effect(&with, 1, "com.alightcreative.effects.invert", &[]).unwrap();
        let scene = parse_scene(&with).unwrap();
        let layer = &scene.layers[0];
        assert_eq!(effects(layer), vec!["com.alightcreative.effects.blur", "com.alightcreative.effects.invert"]);
        assert!(layer.effects[0].locally_applied);
        let more = set_effect_value(&with, 1, 0, "amount", "float", "12.5").unwrap();
        let more = set_effect_value(&more, 1, 1, "level", "float", "3").unwrap();
        let scene = parse_scene(&more).unwrap();
        assert_eq!(scene.layers[0].effects[0].float_at("amount", 0.0), Some(12.5));
        assert_eq!(scene.layers[0].effects[1].float_at("level", 0.0), Some(3.0));
        let less = remove_effect(&more, 1, 0).unwrap();
        let scene = parse_scene(&less).unwrap();
        assert_eq!(effects(&scene.layers[0]), vec!["com.alightcreative.effects.invert"]);
        assert!(remove_effect(&less, 1, 5).is_err());
        assert!(add_effect(&less, 9, "x", &[]).is_err());
    }

    const ANIMATING: &str = r##"<scene width="200" height="200" totalTime="4000" fps="30">
  <shape id="1" startTime="1000" endTime="3000" fillType="color" s=".rect">
    <transform><location value="100,100,0"/><opacity value="1"/></transform>
  </shape>
</scene>"##;

    fn location_keys(xml: &str) -> Vec<(f32, [f32; 2])> {
        let scene = parse_scene(xml).unwrap();
        scene.layers[0]
            .transform
            .location
            .keyframes()
            .iter()
            .map(|k| (k.time, k.value))
            .collect()
    }

    #[test]
    fn keys_are_put_down_in_time_order_and_taken_up_again() {
        // The layer runs 1000..3000, so 2000 is the middle of it.
        let (a, put) = toggle_key(ANIMATING, 1, Channel::Position, 2000.0, 16.0).unwrap();
        assert!(put);
        assert_eq!(location_keys(&a), vec![(0.5, [100.0, 100.0])]);
        let (b, put) = toggle_key(&a, 1, Channel::Position, 3000.0, 16.0).unwrap();
        assert!(put);
        let (c, _) = toggle_key(&b, 1, Channel::Position, 1000.0, 16.0).unwrap();
        let times: Vec<f32> = location_keys(&c).iter().map(|k| k.0).collect();
        assert_eq!(times, vec![0.0, 0.5, 1.0]);
        assert_eq!(key_state(&c, 1, Channel::Position, 2000.0, 16.0), KeyState::Keyed);
        assert_eq!(key_state(&c, 1, Channel::Position, 2500.0, 16.0), KeyState::Animated);
        assert_eq!(key_state(&c, 1, Channel::Size, 2000.0, 16.0), KeyState::Still);
        // Off again, down to the last one, which leaves a plain value.
        let (d, put) = toggle_key(&c, 1, Channel::Position, 2000.0, 16.0).unwrap();
        assert!(!put);
        assert_eq!(location_keys(&d).len(), 2);
        let (e, _) = toggle_key(&d, 1, Channel::Position, 3000.0, 16.0).unwrap();
        let (f, _) = toggle_key(&e, 1, Channel::Position, 1000.0, 16.0).unwrap();
        assert!(location_keys(&f).is_empty());
        assert_eq!(parse_scene(&f).unwrap().layers[0].transform.location.sample(0.3), [100.0, 100.0]);
        // Outside the layer there is nothing to key.
        assert!(toggle_key(ANIMATING, 1, Channel::Position, 500.0, 16.0).is_err());
    }

    #[test]
    fn a_move_at_the_playhead_keys_instead_of_shifting_every_key() {
        let (a, _) = toggle_key(ANIMATING, 1, Channel::Position, 1000.0, 16.0).unwrap();
        let (b, _) = toggle_key(&a, 1, Channel::Position, 3000.0, 16.0).unwrap();
        // Half way through, 50 to the right: a new key, the others where they were.
        let moved = offset_layers_at(&b, &[(1, [50.0, 0.0])], Some(2000.0)).unwrap();
        let keys = location_keys(&moved);
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], (0.0, [100.0, 100.0]));
        assert_eq!(keys[1], (0.5, [150.0, 100.0]));
        assert_eq!(keys[2], (1.0, [100.0, 100.0]));
        // Without a playhead it is the old thing: every key goes.
        let all = offset_layers_at(&b, &[(1, [50.0, 0.0])], None).unwrap();
        assert_eq!(location_keys(&all).iter().map(|k| k.1[0]).collect::<Vec<_>>(), vec![150.0, 150.0]);
        // A channel without keys is just set, playhead or not.
        let turned = turn_layers_at(&b, &[1], 30.0, Some(2000.0)).unwrap();
        assert_eq!(parse_scene(&turned).unwrap().layers[0].transform.rotation.sample(0.2), 30.0);
    }

    #[test]
    fn a_key_takes_an_easing_and_the_value_follows_it() {
        let (a, _) = toggle_key(ANIMATING, 1, Channel::Opacity, 1000.0, 16.0).unwrap();
        let faded = fade_layers_at(&a, &[1], -1.0, Some(1000.0)).unwrap();
        let (b, _) = toggle_key(&faded, 1, Channel::Opacity, 3000.0, 16.0).unwrap();
        let b = fade_layers_at(&b, &[1], 1.0, Some(3000.0)).unwrap();
        // How a key is reached is set on the key it arrives at.
        let (c, name) = step_easing(&b, 1, &[Channel::Opacity], 3000.0, 16.0).unwrap();
        assert_eq!(name, Some("Ease in"));
        let at = |xml: &str| parse_scene(xml).unwrap().layers[0].transform.opacity.sample(0.25);
        // Opacity runs from 0 at the start to 1 at the end; slow at first with ease in.
        assert!((at(&b) - 0.25).abs() < 0.01, "{}", at(&b));
        assert!(at(&c) < 0.2, "{} {c}", at(&c));
        let (_, none) = step_easing(&b, 1, &[Channel::Opacity], 2000.0, 16.0).unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn layers_are_grouped_where_the_top_one_was_and_taken_apart_again() {
        let xml = r##"<scene width="200" height="200" totalTime="4000" fps="30">
  <shape id="1" startTime="0" endTime="2000" fillType="color" s=".rect"/>
  <shape id="2" startTime="500" endTime="4000" fillType="color" s=".rect"/>
  <shape id="3" startTime="0" endTime="4000" fillType="color" s=".rect"/>
  <shape id="4" startTime="0" endTime="4000" fillType="color" s=".rect"/>
</scene>"##;
        let (grouped, group) = group_layers(xml, &[1, 3]).unwrap();
        let scene = parse_scene(&grouped).unwrap();
        // 1 and 3 went in, and the group sits where 3 was: above 2, below 4.
        assert_eq!(scene.layers.iter().map(|l| l.id).collect::<Vec<_>>(), vec![2, group, 4]);
        let held = &scene.layers[1];
        assert_eq!(held.children.iter().map(|l| l.id).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!((held.start_time, held.end_time), (0, 4000));
        assert!(group_layers(xml, &[1]).is_err());
        let (apart, ids) = ungroup_layer(&grouped, group).unwrap();
        assert_eq!(ids, vec![1, 3]);
        let scene = parse_scene(&apart).unwrap();
        assert_eq!(scene.layers.iter().map(|l| l.id).collect::<Vec<_>>(), vec![2, 1, 3, 4]);
        assert!(ungroup_layer(&apart, 2).is_err());
    }

    #[test]
    fn grouping_lets_go_of_a_parent_the_group_does_not_hold() {
        let xml = r##"<scene width="200" height="200" totalTime="1000" fps="30">
  <nullobj id="1" startTime="0" endTime="1000"><transform><location value="50,0,0"/></transform></nullobj>
  <shape id="2" startTime="0" endTime="1000" fillType="color" s=".rect" parent="1"><transform><location value="10,0,0"/></transform></shape>
  <shape id="3" startTime="0" endTime="1000" fillType="color" s=".rect"/>
</scene>"##;
        let (grouped, _) = group_layers(xml, &[2, 3]).unwrap();
        let scene = parse_scene(&grouped).unwrap();
        let child = scene.all_layers().into_iter().find(|l| l.id == 2).unwrap().clone();
        assert_eq!(child.parent, None);
        assert_eq!(child.transform.location.sample(0.0)[0], 60.0);
    }

    #[test]
    fn a_bookmark_is_put_down_and_taken_up_again() {
        let (xml, added) = toggle_bookmark(TIMED, 1200, 60).unwrap();
        assert!(added);
        assert_eq!(parse_scene(&xml).unwrap().bookmarks, vec![1200.0]);
        // Another a little way off is a second one; the same place removes it.
        let (xml, added) = toggle_bookmark(&xml, 2000, 60).unwrap();
        assert!(added);
        assert_eq!(parse_scene(&xml).unwrap().bookmarks, vec![1200.0, 2000.0]);
        let (xml, added) = toggle_bookmark(&xml, 1230, 60).unwrap();
        assert!(!added);
        assert_eq!(parse_scene(&xml).unwrap().bookmarks, vec![2000.0]);
    }

    #[test]
    fn footage_speed_is_set_read_and_followed_by_a_trim() {
        let (xml, n) = set_speed(TIMED, &[4, 1], 2.0).unwrap();
        // Only the precomposition plays footage; the plain shape is left alone.
        assert_eq!(n, 1);
        let scene = parse_scene(&xml).unwrap();
        let nested = scene.layers.iter().find(|l| l.id == 4).unwrap();
        assert_eq!(nested.speed, 2.0);
        assert_eq!(scene.layers[0].speed, 1.0);
        // Twice as fast: half a second in, the footage is a whole second in.
        assert_eq!(nested.source_ms(1500.0), 100.0 + 1000.0);
        // Cutting the front keeps the same footage under the same scene moment.
        let xml = trim_layer(&xml, 4, 1500, 2000).unwrap();
        let cut = parse_scene(&xml).unwrap().layers.iter().find(|l| l.id == 4).cloned().unwrap();
        assert_eq!(cut.in_time, 100 + 1000);
        assert_eq!(cut.source_ms(1500.0), 1100.0);
        assert_eq!(cut.source_ms(1700.0), 1100.0 + 400.0);
        // Back to 1x drops the attribute.
        let (xml, _) = set_speed(&xml, &[4], 1.0).unwrap();
        assert!(!xml.contains("speed="), "{xml}");
    }

    #[test]
    fn a_frozen_layer_holds_the_frame_under_the_playhead() {
        let xml = freeze_frame(TIMED, 4, 1400).unwrap();
        let nested = parse_scene(&xml).unwrap().layers.iter().find(|l| l.id == 4).cloned().unwrap();
        assert_eq!(nested.speed, 0.0);
        assert_eq!(nested.source_ms(1400.0), 500.0);
        assert_eq!(nested.source_ms(1900.0), 500.0);
        assert!(freeze_frame(TIMED, 4, 5000).is_err());
        assert!(freeze_frame(TIMED, 1, 1500).is_err(), "a plain shape has no footage");
    }

    #[test]
    fn a_clipping_mask_is_turned_on_and_off() {
        let xml = set_clipping_mask(TIMED, &[1], true).unwrap();
        assert!(parse_scene(&xml).unwrap().layers[0].clipping_mask);
        let xml = set_clipping_mask(&xml, &[1], false).unwrap();
        assert!(!parse_scene(&xml).unwrap().layers[0].clipping_mask);
        assert!(!xml.contains("clippingMask"), "{xml}");
    }

    #[test]
    fn a_bookmark_can_be_named_and_unnamed() {
        let (xml, _) = toggle_bookmark(TIMED, 1200, 60).unwrap();
        let (xml, found) = name_bookmark(&xml, 1210, 60, "drop").unwrap();
        assert!(found);
        let scene = parse_scene(&xml).unwrap();
        assert_eq!((scene.bookmarks.clone(), scene.bookmark_names.clone()), (vec![1200.0], vec!["drop".to_string()]));
        let (xml, found) = name_bookmark(&xml, 3000, 60, "nope").unwrap();
        assert!(!found);
        let (xml, _) = name_bookmark(&xml, 1200, 60, "  ").unwrap();
        assert!(parse_scene(&xml).unwrap().bookmark_names[0].is_empty());
    }

    #[test]
    fn a_layers_volume_and_mute_are_set_and_cleared() {
        let xml = set_sound(TIMED, &[1], Some(0.5), Some(true)).unwrap();
        let layer = parse_scene(&xml).unwrap().layers[0].clone();
        assert_eq!((layer.volume, layer.muted), (0.5, true));
        let xml = set_sound(&xml, &[1], Some(1.0), Some(false)).unwrap();
        assert!(!xml.contains("volume=") && !xml.contains("muted="), "{xml}");
        let layer = parse_scene(&xml).unwrap().layers[0].clone();
        assert_eq!((layer.volume, layer.muted), (1.0, false));
        // Never louder than twice as recorded, nor below silence.
        let xml = set_sound(TIMED, &[1], Some(5.0), None).unwrap();
        assert_eq!(parse_scene(&xml).unwrap().layers[0].volume, 2.0);
    }

    #[test]
    fn a_trimmed_layer_keeps_every_key_at_its_second() {
        let before = parse_scene(TIMED).unwrap();
        let xml = trim_layer(TIMED, 1, 1500, 2500).unwrap();
        let after = parse_scene(&xml).unwrap();
        let (was, now) = (&before.layers[0], &after.layers[0]);
        assert_eq!((now.start_time, now.end_time), (1500, 2500));
        assert_eq!(key_times(now), key_times(was));
        assert_eq!(key_times(now), [0, 2000, 3000, 1000, 3000]);
        // A layer with no footage of its own gets no source offset.
        assert_eq!(now.in_time, 0);

        // A group's keys are its own; what is in it has its own window.
        let xml = trim_layer(TIMED, 2, 1000, 3000).unwrap();
        let group = &parse_scene(&xml).unwrap().layers[1];
        assert_eq!(key_times(group), [1000]);
        assert_eq!(group.children, before.layers[1].children);

        // A precomposition cut at the front starts further into its own footage.
        let xml = trim_layer(TIMED, 4, 1400, 2000).unwrap();
        let nested = &parse_scene(&xml).unwrap().layers[2];
        assert_eq!((nested.start_time, nested.in_time), (1400, 500));
        assert!(xml.contains(r#"outTime="1100""#), "{xml}");
    }

    #[test]
    fn moving_a_group_takes_its_layers_along() {
        let xml = shift_layers(TIMED, &[2, 4], 250).unwrap();
        let scene = parse_scene(&xml).unwrap();
        let group = &scene.layers[1];
        assert_eq!((group.start_time, group.end_time), (250, 4250));
        assert_eq!(
            (group.children[0].start_time, group.children[0].end_time),
            (750, 1750)
        );
        // The precomposition moves; its insides run on their own clock.
        assert_eq!(scene.layers[2].start_time, 1250);
        assert!(xml.contains(r#"<shape id="9" startTime="0" endTime="500""#));
        assert_eq!(scene.layers[0].start_time, 1000);
    }

    #[test]
    fn layers_change_places_within_their_group() {
        assert_eq!(ids(&restack_layers(TIMED, &[1], 4, true).unwrap()), [2, 4, 1]);
        assert_eq!(ids(&restack_layers(TIMED, &[4], 1, false).unwrap()), [4, 1, 2]);
        assert_eq!(ids(&restack_layers(TIMED, &[1, 4], 2, true).unwrap()), [2, 1, 4]);
        assert!(restack_layers(TIMED, &[3], 1, true).is_err());
        assert!(restack_layers(TIMED, &[2], 3, true).is_err());
    }

    #[test]
    fn turning_and_fading_change_every_key() {
        let xml = turn_layers(TIMED, &[2], -15.0).unwrap();
        let group = &parse_scene(&xml).unwrap().layers[1];
        assert_eq!(group.transform.rotation.sample(0.25), 75.0);
        let xml = fade_layers(TIMED, &[3], 0.9).unwrap();
        let child = &parse_scene(&xml).unwrap().layers[1].children[0];
        assert_eq!(child.transform.opacity.sample(0.5), 1.0);
    }
}

#[cfg(test)]
mod media_tests {
    use super::*;

    const XML: &str = r#"<scene width="1000" height="2000" totalTime="4000" fps="30"><media uri="amproj:a.png" sig="AAAA1111" type="image/png"/><shape id="1" startTime="0" endTime="4000" fillType="media" fillImage="amproj:a.png" s=".rect"/><text id="2" startTime="0" endTime="4000" fillType="color"><content>x</content></text></scene>"#;

    fn file(name: &str, mime: &str, hash: &str) -> NewMedia {
        NewMedia {
            name: name.into(),
            mime: mime.into(),
            hash: hash.into(),
            size: 3,
            dimensions: Some((500, 500)),
            duration_us: None,
        }
    }

    #[test]
    fn a_layer_takes_another_file_and_a_taken_name_gets_a_new_one() {
        let video = file("a.png", "video/mp4", "BBBB2222CCCC");
        let (xml, (uri, done)) = set_media(XML, &[1, 2], &video).unwrap();
        assert_eq!((uri.as_str(), done), ("amproj:BBBB2222-a.png", 1));
        assert!(xml.contains(r#"fillVideo="amproj:BBBB2222-a.png""#));
        assert!(!xml.contains("fillImage"));
        assert_eq!(parse_scene(&xml).unwrap().media.len(), 2);
        assert!(set_media(XML, &[2], &video).is_err());
    }

    #[test]
    fn a_layer_named_after_its_file_follows_the_new_one() {
        let named = XML.replace(r#"<shape id="1""#, r#"<shape id="1" label="a.png""#);
        let other = file("c.png", "image/png", "FFFF6666");
        let (xml, _) = set_media(&named, &[1], &other).unwrap();
        assert_eq!(parse_scene(&xml).unwrap().layers[0].label, "c.png");
    }

    #[test]
    fn a_new_layer_goes_on_top_fitted_to_the_canvas() {
        let photo = file("b.png", "image/png", "CCCC3333");
        let (xml, (id, _)) = add_media_layer(XML, &photo, (1000, 4000)).unwrap();
        let scene = parse_scene(&xml).unwrap();
        let top = scene.layers.last().unwrap();
        assert_eq!((top.id, top.start_time, top.end_time), (id, 1000, 4000));
        assert_eq!(id, 3);
        assert!(xml.contains(r#"value="500,500""#), "{xml}");
        // The same file again is not declared twice.
        let (xml, _) = add_media_layer(&xml, &photo, (0, 1000)).unwrap();
        assert_eq!(parse_scene(&xml).unwrap().media.len(), 2);
    }

    #[test]
    fn a_song_is_added_and_then_replaced() {
        let song = file("s.mp3", "audio/mpeg", "DDDD4444");
        let (xml, uri) = set_song(XML, &song).unwrap();
        assert_eq!(parse_scene(&xml).unwrap().audio[0].src, uri);
        let other = file("t.mp3", "audio/mpeg", "EEEE5555");
        let (xml, uri) = set_song(&xml, &other).unwrap();
        let audio = parse_scene(&xml).unwrap().audio;
        assert_eq!((audio.len(), audio[0].src.clone()), (1, uri));
    }

    #[test]
    fn pushing_a_layer_back_keeps_every_key_and_adds_the_third_number() {
        let xml = r#"<scene width="100" height="100" totalTime="1000"><shape id="1" startTime="0" endTime="1000" s=".rect"><transform><location><kf t="0" v="10,20"/><kf t="1" v="30,40,5"/></location></transform></shape><shape id="2" startTime="0" endTime="1000" s=".rect"></shape></scene>"#;
        let next = push_layers(xml, &[1, 2], 100.0).unwrap();
        let scene = crate::parse_scene(&next).unwrap();
        let one = &scene.layers[0].transform;
        assert_eq!(one.z.sample(0.0), 100.0);
        assert_eq!(one.z.sample(1.0), 105.0);
        assert_eq!(one.location.sample(1.0), [30.0, 40.0]);
        assert_eq!(scene.layers[1].transform.z.sample(0.0), 100.0);
    }

}
