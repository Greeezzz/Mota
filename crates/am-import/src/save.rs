//! Writes a project back out as a package.
//!
//! The scene XML it came from is kept and only what was edited is rewritten, so
//! everything this editor does not model (the app's own attributes, effects it
//! cannot draw) is still there when the file is opened again.

use std::io::{Cursor, Write};

use am_core::scene::{Effect, Fill, Layer, LayerKind, Scene, Transform};
use am_core::{Animated, Easing, Keyframe};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

use crate::{parse_scene, ImportError};

/// A file the person put where the preset's media of `uri` was.
pub struct Swap {
    pub uri: String,
    /// Their file's name; adjusted if the project already uses it.
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub dimensions: Option<(u32, u32)>,
    pub duration_us: Option<u64>,
}

/// A layer's effects and movement, as written in the file, so they can be put
/// on another layer, in this project or any other.
#[derive(Debug, Clone, Default)]
pub struct Clip {
    /// Each animated transform channel by name, with its element.
    motion: Vec<(String, Vec<Event<'static>>)>,
    effects: Vec<Vec<Event<'static>>>,
}

impl Clip {
    pub fn has_motion(&self) -> bool {
        !self.motion.is_empty()
    }

    pub fn effect_count(&self) -> usize {
        self.effects.len()
    }

    pub fn moves(&self, channel: &str) -> bool {
        self.motion.iter().any(|(name, _)| name == channel)
    }

    /// The clip as a small XML file of its own.
    pub fn to_xml(&self) -> Result<String, ImportError> {
        let mut events = vec![Event::Start(BytesStart::new("motaPreset"))];
        events.push(Event::Start(BytesStart::new("transform")));
        for (_, element) in &self.motion {
            events.extend_from_slice(element);
        }
        events.push(Event::End(BytesEnd::new("transform")));
        for element in &self.effects {
            events.extend_from_slice(element);
        }
        events.push(Event::End(BytesEnd::new("motaPreset")));
        write(&events)
    }

    pub fn from_xml(xml: &str) -> Result<Self, ImportError> {
        let events = read(xml)?;
        let root = events
            .iter()
            .position(|e| matches!(e, Event::Start(e) if tag(e) == "motaPreset"))
            .ok_or_else(|| fail("that is not a Mota effect preset"))?;
        Ok(Self::of(&events, root))
    }

    /// Takes what moves and what is applied from the element at `layer`.
    fn of(events: &[Event<'static>], layer: usize) -> Self {
        let mut clip = Self::default();
        if !matches!(events[layer], Event::Start(_)) {
            return clip;
        }
        for (a, _) in children(events, layer, "transform") {
            if !matches!(events[a], Event::Start(_)) {
                continue;
            }
            for channel in CHANNELS {
                for (from, to) in children(events, a, channel) {
                    let element = &events[from..to];
                    let keyed = element.iter().any(|event| {
                        matches!(event, Event::Start(e) | Event::Empty(e) if tag(e) == "kf")
                    });
                    if keyed {
                        clip.motion.push((channel.to_string(), element.to_vec()));
                    }
                }
            }
        }
        for (a, b) in children(events, layer, "effect") {
            clip.effects.push(events[a..b].to_vec());
        }
        clip
    }

    /// What the clip holds, read the way a layer carrying it would be.
    pub fn values(&self) -> Result<(Transform, Vec<Effect>), ImportError> {
        let inner = self.to_xml()?;
        let inner = inner
            .trim_start_matches("<motaPreset>")
            .trim_end_matches("</motaPreset>");
        let scene = parse_scene(&format!(
            r#"<scene width="1" height="1" totalTime="1"><shape id="1" startTime="0" endTime="1" s=".rect">{inner}</shape></scene>"#
        ))?;
        let layer = scene
            .layers
            .into_iter()
            .next()
            .ok_or_else(|| fail("the preset is empty"))?;
        Ok((layer.transform, layer.effects))
    }
}

/// A clip put on one layer: its movement, its effects, or both.
#[derive(Debug, Clone)]
pub struct Paste {
    pub to: u32,
    pub clip: Clip,
    pub motion: bool,
    pub effects: bool,
}

/// Copies a layer as it stands now, keyframes moved in the editor included.
pub fn copy_clip(
    xml: &str,
    current: &Scene,
    pastes: &[Paste],
    layer: u32,
) -> Result<Clip, ImportError> {
    let events = read(&current_xml(xml, current, pastes)?)?;
    let at = find_layer(&events, layer).ok_or_else(|| fail("that layer cannot be copied"))?;
    Ok(Clip::of(&events, at))
}

/// The XML of the project as it stands now, keeping the media it came with.
pub fn current_xml(xml: &str, current: &Scene, pastes: &[Paste]) -> Result<String, ImportError> {
    let events = pasted(read(xml)?, pastes)?;
    let original = parse_scene(&write(&events)?)?;
    write(&patch(events, &original, current, &[], &[])?)
}

/// A project ready to be zipped.
pub struct Project {
    pub xml: String,
    pub files: Vec<PackedFile>,
}

/// One media file of a saved project.
#[derive(Debug, PartialEq, Eq)]
pub struct PackedFile {
    pub name: String,
    /// The hash its `<media>` entry is found by, which is the SHA-1 of the file
    /// unless the entry already said otherwise.
    pub hash: String,
    pub bytes: Vec<u8>,
}

pub(crate) const LAYER_TAGS: [&str; 8] = [
    "shape",
    "text",
    "group",
    "brush",
    "solid",
    "image",
    "embedScene",
    "nullobj",
];
const CHANNELS: [&str; 7] = [
    "location", "scale", "rotation", "anchor", "opacity", "skew", "z",
];

pub(crate) fn fail(message: impl std::fmt::Display) -> ImportError {
    ImportError::Io(format!("could not save: {message}"))
}

/// Builds the saved project from the XML it was opened from, the scene as it is
/// now, the files swapped in and the pastes made, in the order they were made.
/// `bytes_of` supplies the media that was not swapped.
pub fn build_project<'a>(
    xml: &str,
    current: &Scene,
    swaps: &[Swap],
    pastes: &[Paste],
    bytes_of: impl Fn(&str) -> Option<&'a [u8]>,
) -> Result<Project, ImportError> {
    let events = pasted(read(xml)?, pastes)?;
    let original = parse_scene(&write(&events)?)?;

    let renames = renames(&original, swaps);
    let xml = write(&patch(events, &original, current, swaps, &renames)?)?;

    let mut files: Vec<PackedFile> = Vec::new();
    for media in &parse_scene(&xml)?.media {
        let name = name_of(&media.uri).to_string();
        if files.iter().any(|f| f.name == name) {
            continue;
        }
        let swapped = renames
            .iter()
            .position(|(_, uri)| *uri == media.uri)
            .map(|i| swaps[i].bytes.as_slice());
        if let Some(bytes) = swapped.or_else(|| bytes_of(&media.uri)) {
            let hash = media
                .content_hash()
                .map(str::to_uppercase)
                .unwrap_or_else(|| sha1(bytes));
            files.push(PackedFile {
                name,
                hash,
                bytes: bytes.to_vec(),
            });
        }
    }
    Ok(Project { xml, files })
}

/// The project as the bytes of an `.alight` file.
pub fn write_package(xml_name: &str, project: &Project) -> Result<Vec<u8>, ImportError> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    // Pictures, video and sound are already compressed.
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let packed = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut manifest = Vec::new();
    for file in &project.files {
        zip.start_file(file.name.as_str(), stored).map_err(fail)?;
        zip.write_all(&file.bytes).map_err(fail)?;
        manifest.push(format!("{}:{}", file.hash, file.name));
    }
    zip.start_file(xml_name, packed).map_err(fail)?;
    zip.write_all(project.xml.as_bytes()).map_err(fail)?;
    zip.start_file("manifest.txt", packed).map_err(fail)?;
    zip.write_all(manifest.join("\n").as_bytes())
        .map_err(fail)?;
    Ok(zip.finish().map_err(fail)?.into_inner())
}

fn sha1(bytes: &[u8]) -> String {
    sha1_smol::Sha1::from(bytes)
        .digest()
        .to_string()
        .to_uppercase()
}

/// The file name a media URI ends in.
pub(crate) fn name_of(uri: &str) -> &str {
    let last = uri.rsplit('/').next().unwrap_or(uri);
    last.split_once(':').map_or(last, |(_, name)| name)
}

/// The new URI for each swap, never one the project already uses.
fn renames(original: &Scene, swaps: &[Swap]) -> Vec<(String, String)> {
    let mut taken: Vec<String> = original
        .media
        .iter()
        .map(|m| name_of(&m.uri).to_lowercase())
        .collect();
    swaps
        .iter()
        .map(|swap| {
            let clean: String = swap
                .name
                .chars()
                .map(|c| if ":/\\".contains(c) { '_' } else { c })
                .collect();
            let mut name = clean.clone();
            if taken.contains(&name.to_lowercase()) {
                name = format!("{}-{clean}", &sha1(&swap.bytes)[..8]);
            }
            taken.push(name.to_lowercase());
            (swap.uri.clone(), format!("amproj:{name}"))
        })
        .collect()
}

pub(crate) fn read(xml: &str) -> Result<Vec<Event<'static>>, ImportError> {
    let mut reader = Reader::from_str(xml);
    let mut events = Vec::new();
    loop {
        match reader.read_event().map_err(fail)? {
            Event::Eof => return Ok(events),
            event => events.push(event.into_owned()),
        }
    }
}

pub(crate) fn write(events: &[Event<'static>]) -> Result<String, ImportError> {
    let mut writer = Writer::new(Vec::new());
    for event in events {
        writer.write_event(event.borrow()).map_err(fail)?;
    }
    String::from_utf8(writer.into_inner()).map_err(fail)
}

pub(crate) fn tag(e: &BytesStart) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).into_owned()
}

pub(crate) fn get(e: &BytesStart, key: &str) -> Option<String> {
    e.try_get_attribute(key)
        .ok()
        .flatten()
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

/// The same element with attributes changed: `change` returns the new name and
/// value, or `None` to keep one as written.
pub(crate) fn with_attributes(
    e: &BytesStart,
    drop: &[&str],
    change: impl Fn(&str, &str) -> Option<(String, String)>,
    add: &[(&str, String)],
) -> Result<BytesStart<'static>, ImportError> {
    let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
    let mut out = BytesStart::new(name);
    let mut seen = Vec::new();
    let mut changed = false;
    for attribute in e.attributes() {
        let attribute = attribute.map_err(fail)?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        if drop.contains(&key.as_str()) {
            changed = true;
            continue;
        }
        let value = attribute.unescape_value().map_err(fail)?;
        if let Some((_, new)) = add.iter().find(|(k, _)| *k == key) {
            changed = true;
            out.push_attribute((key.as_str(), new.as_str()));
        } else if let Some((k, v)) = change(&key, &value) {
            changed = true;
            out.push_attribute((k.as_str(), v.as_str()));
        } else {
            out.push_attribute(attribute);
        }
        seen.push(key);
    }
    for (key, value) in add {
        if !seen.iter().any(|k| k == key) {
            changed = true;
            out.push_attribute((*key, value.as_str()));
        }
    }
    // Left exactly as written when nothing differs.
    Ok(if changed { out } else { e.to_owned() })
}

/// The index one past the element that starts at `start`.
pub(crate) fn end_of(events: &[Event], start: usize) -> usize {
    if !matches!(events[start], Event::Start(_)) {
        return start + 1;
    }
    let mut depth = 0;
    for (i, event) in events.iter().enumerate().skip(start) {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    events.len()
}

/// The direct children of the element at `start` that are called `name`.
pub(crate) fn children(events: &[Event], start: usize, name: &str) -> Vec<(usize, usize)> {
    let end = end_of(events, start);
    let mut found = Vec::new();
    let mut i = start + 1;
    while i + 1 < end {
        match &events[i] {
            Event::Start(e) | Event::Empty(e) => {
                let next = end_of(events, i);
                if tag(e) == name {
                    found.push((i, next));
                }
                i = next;
            }
            _ => i += 1,
        }
    }
    found
}

/// Where the layer with this id starts, outside any precomposition: those are
/// the layers the editor can select.
pub(crate) fn find_layer(events: &[Event], id: u32) -> Option<usize> {
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Start(e) | Event::Empty(e) => {
                let name = tag(e);
                if LAYER_TAGS.contains(&name.as_str())
                    && get(e, "id").and_then(|v| am_core::scene::layer_id(&v)) == Some(id)
                {
                    return Some(i);
                }
                i = if name == "embedScene" {
                    end_of(events, i)
                } else {
                    i + 1
                };
            }
            _ => i += 1,
        }
    }
    None
}

/// Replaces the direct children called `name` of the element at `at` with
/// `new`, where the first of them was.
pub(crate) fn replace_children(
    events: &mut Vec<Event<'static>>,
    at: usize,
    name: &str,
    new: Vec<Event<'static>>,
) {
    if let Event::Empty(e) = &events[at] {
        let open = e.clone();
        let close = String::from_utf8_lossy(open.name().as_ref()).into_owned();
        events[at] = Event::Start(open);
        events.insert(at + 1, Event::End(BytesEnd::new(close)));
    }
    let found = children(events, at, name);
    let put = found.first().map_or(end_of(events, at) - 1, |(a, _)| *a);
    for (a, b) in found.iter().rev() {
        events.drain(*a..*b);
    }
    events.splice(put..put, new);
}

fn pasted(
    mut events: Vec<Event<'static>>,
    pastes: &[Paste],
) -> Result<Vec<Event<'static>>, ImportError> {
    for paste in pastes {
        let to = find_layer(&events, paste.to).ok_or_else(|| fail("a pasted layer is gone"))?;
        if paste.motion && paste.clip.has_motion() {
            if children(&events, to, "transform").is_empty() {
                let new = vec![
                    Event::Start(BytesStart::new("transform")),
                    Event::End(BytesEnd::new("transform")),
                ];
                replace_children(&mut events, to, "transform", new);
            }
            for (channel, element) in &paste.clip.motion {
                let transform = children(&events, to, "transform")[0].0;
                replace_children(&mut events, transform, channel, element.clone());
            }
        }
        if paste.effects && !paste.clip.effects.is_empty() {
            replace_children(&mut events, to, "effect", paste.clip.effects.concat());
        }
    }
    Ok(events)
}

/// Layers in the order their elements appear in the file.
fn in_file_order<'a>(layers: &'a [Layer], out: &mut Vec<&'a Layer>) {
    for layer in layers {
        out.push(layer);
        in_file_order(&layer.children, out);
        if let LayerKind::Nested(inner) = &layer.kind {
            in_file_order(&inner.layers, out);
        }
    }
}

/// One keyframe flattened so two can be compared whatever the channel holds.
type Key = (f32, Vec<f32>, Easing);

fn keys<T: Clone>(a: &Animated<T>, flat: impl Fn(&Keyframe<T>) -> Vec<f32>) -> Vec<Key> {
    a.keyframes()
        .iter()
        .map(|k| (k.time, flat(k), k.easing.clone()))
        .collect()
}

fn channel_keys(t: &Transform, channel: &str) -> Vec<Key> {
    let pair = |k: &Keyframe<[f32; 2]>| k.value.to_vec();
    let one = |k: &Keyframe<f32>| vec![k.value];
    match channel {
        // Depth is written inside `location`, so it is part of that key.
        "location" => keys(&t.location, |k| {
            let mut v = k.value.to_vec();
            v.extend(
                t.z.keyframes()
                    .iter()
                    .find(|z| (z.time - k.time).abs() < 1e-4)
                    .map(|z| z.value),
            );
            v
        }),
        "scale" => keys(&t.scale, pair),
        "anchor" => keys(&t.anchor, pair),
        "rotation" => keys(&t.rotation, one),
        "opacity" => keys(&t.opacity, one),
        "skew" => keys(&t.skew, one),
        _ => keys(&t.z, one),
    }
}

/// The channel element at `events[start..end]` with its keyframes moved or
/// dropped to match `now`. Each written `<kf>` is reused, so nothing about its
/// value or curve is re-encoded.
fn rekey(
    events: &[Event<'static>],
    before: &[Key],
    now: &[Key],
) -> Result<Vec<Event<'static>>, ImportError> {
    if now.is_empty() {
        return Ok(Vec::new());
    }
    let mut written: Vec<(f32, BytesStart<'static>)> = events
        .iter()
        .filter_map(|event| match event {
            Event::Empty(e) | Event::Start(e) if tag(e) == "kf" => {
                let t = get(e, "t")?.trim().parse().ok()?;
                Some((t, e.clone()))
            }
            _ => None,
        })
        .collect();
    written.sort_by(|a, b| a.0.total_cmp(&b.0));
    if written.len() != before.len() {
        return Err(fail("the keyframes do not line up with the file"));
    }
    let Some(Event::Start(open)) = events.first() else {
        return Err(fail("a keyframed channel has no opening tag"));
    };
    let mut out = vec![Event::Start(open.clone())];
    let mut used = vec![false; before.len()];
    for (time, value, easing) in now {
        let i = (0..before.len())
            .find(|&i| !used[i] && before[i].1 == *value && before[i].2 == *easing)
            .ok_or_else(|| fail("a keyframe has no match in the file"))?;
        used[i] = true;
        out.push(Event::Empty(with_attributes(
            &written[i].1,
            &[],
            |_, _| None,
            &[("t", time.to_string())],
        )?));
    }
    out.extend(events.last().cloned());
    Ok(out)
}

fn swap_attributes(swap: &Swap, uri: &str) -> Vec<(&'static str, String)> {
    let name = name_of(uri).to_string();
    let mut add = vec![
        ("uri", uri.to_string()),
        ("filename", name.clone()),
        ("title", name),
        ("type", swap.mime.clone()),
        ("size", swap.bytes.len().to_string()),
        ("sig", sha1(&swap.bytes)),
    ];
    if let Some((w, h)) = swap.dimensions {
        add.push(("width", w.to_string()));
        add.push(("height", h.to_string()));
    }
    if let Some(us) = swap.duration_us {
        add.push(("duration", us.to_string()));
    }
    add
}

/// What the old file's entry said that is not true of the new one.
const STALE: [&str; 5] = ["duration", "fps", "width", "height", "orientation"];

fn patch(
    events: Vec<Event<'static>>,
    original: &Scene,
    current: &Scene,
    swaps: &[Swap],
    renames: &[(String, String)],
) -> Result<Vec<Event<'static>>, ImportError> {
    let (mut before, mut now) = (Vec::new(), Vec::new());
    in_file_order(&original.layers, &mut before);
    in_file_order(&current.layers, &mut now);
    if before.len() != now.len() || before.iter().zip(&now).any(|(a, b)| a.id != b.id) {
        return Err(fail(
            "layers were added or removed, which cannot be saved yet",
        ));
    }

    // Slots that had no `<media>` entry, as in a preset shared as bare XML.
    let undeclared: Vec<usize> = (0..swaps.len())
        .filter(|&i| !original.media.iter().any(|m| m.uri == swaps[i].uri))
        .collect();

    let repoint = |e: &BytesStart| -> Result<BytesStart<'static>, ImportError> {
        with_attributes(
            e,
            &[],
            |key, value| {
                if !matches!(key, "fillImage" | "fillVideo" | "src") {
                    return None;
                }
                let i = renames.iter().position(|(old, _)| old == value)?;
                let key = match key {
                    "src" => "src",
                    _ if swaps[i].mime.starts_with("video/") => "fillVideo",
                    _ => "fillImage",
                };
                Some((key.to_string(), renames[i].1.clone()))
            },
            &[],
        )
    };

    let mut out = Vec::with_capacity(events.len());
    let mut next_layer = 0;
    // For each open element: the layer it is, if it is one.
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut declared = false;
    let mut i = 0;
    while i < events.len() {
        let (e, empty) = match &events[i] {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            other => {
                if matches!(other, Event::End(_)) {
                    open.pop();
                }
                out.push(other.clone());
                i += 1;
                continue;
            }
        };
        let name = tag(e);
        let parent = open.last().copied().flatten();
        let grandparent = open.len().checked_sub(2).and_then(|n| open[n]);

        // Replaced by the copies written right after the layer's opening tag.
        if let Some(n) = parent {
            let recoloured = before[n].fill != now[n].fill && matches!(now[n].fill, Fill::Color(_));
            let retyped =
                text_of(before[n]).map(|t| &t.content) != text_of(now[n]).map(|t| &t.content);
            if (name == "fillColor" && recoloured) || (name == "content" && retyped) {
                i = end_of(&events, i);
                continue;
            }
        }
        if let (Some(n), true, false) = (grandparent, CHANNELS.contains(&name.as_str()), empty) {
            let was = channel_keys(&before[n].transform, &name);
            let is = channel_keys(&now[n].transform, &name);
            if was != is {
                let end = end_of(&events, i);
                out.extend(rekey(&events[i..end], &was, &is)?);
                i = end;
                continue;
            }
        }

        if name == "media" {
            let uri = get(e, "uri").unwrap_or_default();
            let element = match renames.iter().position(|(old, _)| *old == uri) {
                Some(n) => with_attributes(
                    e,
                    &STALE,
                    |_, _| None,
                    &swap_attributes(&swaps[n], &renames[n].1),
                )?,
                None => e.clone(),
            };
            out.push(if empty {
                Event::Empty(element)
            } else {
                open.push(None);
                Event::Start(element)
            });
            i += 1;
            continue;
        }

        let is_layer = LAYER_TAGS.contains(&name.as_str());
        let layer = is_layer.then(|| {
            next_layer += 1;
            next_layer - 1
        });
        let mut element = repoint(e)?;
        let mut inside = Vec::new();
        if let Some(n) = layer {
            if let (Some(was), Some(is)) = (text_of(before[n]), text_of(now[n])) {
                if was.size != is.size {
                    element = with_attributes(
                        &element,
                        &[],
                        |_, _| None,
                        &[("size", is.size.sample(0.0).to_string())],
                    )?;
                }
                if was.content != is.content {
                    inside.push(Event::Start(BytesStart::new("content")));
                    inside.push(Event::Text(BytesText::new(&is.content).into_owned()));
                    inside.push(Event::End(BytesEnd::new("content")));
                }
            }
            if before[n].fill != now[n].fill {
                if let Fill::Color(colour) = &now[n].fill {
                    let mut fill = BytesStart::new("fillColor");
                    fill.push_attribute(("value", colour.sample(0.0).to_hex().as_str()));
                    inside.push(Event::Empty(fill));
                }
            }
        }

        let root = name == "scene" && !declared;
        if root {
            declared = true;
            for &n in &undeclared {
                let mut media = BytesStart::new("media");
                for (key, value) in swap_attributes(&swaps[n], &renames[n].1) {
                    media.push_attribute((key, value.as_str()));
                }
                inside.push(Event::Empty(media));
            }
        }

        if empty && inside.is_empty() {
            out.push(Event::Empty(element));
        } else {
            let close =
                BytesEnd::new(String::from_utf8_lossy(element.name().as_ref()).into_owned());
            out.push(Event::Start(element));
            out.extend(inside);
            if empty {
                out.push(Event::End(close));
            } else {
                open.push(layer);
            }
        }
        i += 1;
    }
    Ok(out)
}

fn text_of(layer: &Layer) -> Option<&am_core::scene::TextContent> {
    match &layer.kind {
        LayerKind::Text(text) => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::Color;

    const XML: &str = r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="t" width="100" height="100" totalTime="1000" fps="30" amver="1">
  <media uri="amproj:a.png" filename="a.png" type="image/png" sig="AA" width="9" height="9" />
  <shape id="1" startTime="0" endTime="1000" fillType="media" fillImage="amproj:a.png" s=".rect" unknownThing="keep &amp; me">
    <transform><location><kf t="0" v="0,0,0"/><kf t="0.5" v="10,0,5" e="cubicBezier 0.1 0.2 0.3 0.4"/><kf t="1" v="20,0,0"/></location></transform>
    <effect id="fx.one"><property name="p" type="float" value="2"/></effect>
  </shape>
  <text id="2" startTime="0" endTime="1000" fillType="color" size="18"><content>old</content></text>
</scene>"##;

    fn layer(scene: &mut Scene, n: usize) -> &mut Layer {
        &mut scene.layers[n]
    }

    #[test]
    fn an_untouched_project_keeps_its_xml() {
        let scene = parse_scene(XML).expect("parses");
        let saved = build_project(XML, &scene, &[], &[], |_| Some(&[7u8][..])).expect("saves");
        assert_eq!(saved.xml, XML);
        assert_eq!(saved.files.len(), 1);
        assert_eq!(
            (saved.files[0].name.as_str(), saved.files[0].hash.as_str()),
            ("a.png", "AA")
        );
    }

    #[test]
    fn a_dropped_position_keyframe_takes_its_depth_with_it() {
        let mut scene = parse_scene(XML).expect("parses");
        let t = &mut layer(&mut scene, 0).transform;
        t.location.keyframes_mut().expect("keyed").remove(1);
        t.z.keyframes_mut().expect("keyed").remove(1);
        let saved = build_project(XML, &scene, &[], &[], |_| None).expect("saves");
        let back = parse_scene(&saved.xml).expect("reads");
        assert_eq!(
            back.layers[0].transform.location,
            scene.layers[0].transform.location
        );
        // Depth that is zero everywhere reads back as a plain zero.
        assert_eq!(back.layers[0].transform.z.sample(0.5), 0.0);
    }

    #[test]
    fn edits_come_back_when_the_package_is_opened_again() {
        let mut scene = parse_scene(XML).expect("parses");
        // Move the middle key and drop the last, in both channels it lives in.
        for channel in [true, false] {
            let t = &mut layer(&mut scene, 0).transform;
            if channel {
                let keys = t.location.keyframes_mut().expect("keyed");
                keys[1].time = 0.25;
                keys.pop();
            } else {
                let keys = t.z.keyframes_mut().expect("keyed");
                keys[1].time = 0.25;
                keys.pop();
            }
        }
        if let LayerKind::Text(text) = &mut layer(&mut scene, 1).kind {
            text.content = "halo <kamu> & aku".into();
            text.size = Animated::Static(40.0);
        }
        layer(&mut scene, 1).fill = Fill::Color(Animated::Static(Color::rgba(1.0, 0.0, 0.0, 1.0)));
        let swap = Swap {
            uri: "amproj:a.png".into(),
            name: "my: clip.mp4".into(),
            mime: "video/mp4".into(),
            bytes: vec![1, 2, 3],
            dimensions: Some((4, 2)),
            duration_us: Some(1_000_000),
        };
        // Copied after the keys were moved, so the move travels with it.
        let clip = copy_clip(XML, &scene, &[], 1).expect("copies");
        assert!(clip.has_motion() && clip.moves("location") && !clip.moves("scale"));
        assert_eq!(clip.effect_count(), 1);
        let clip = Clip::from_xml(&clip.to_xml().expect("writes")).expect("reads");
        let (transform, effects) = clip.values().expect("parses");
        assert_eq!(transform.location, scene.layers[0].transform.location);
        assert_eq!(transform.z, scene.layers[0].transform.z);
        let paste = Paste {
            to: 2,
            clip,
            effects: true,
            motion: true,
        };
        // What the editor does to the scene when pasting.
        scene.layers[1].transform.location = transform.location;
        scene.layers[1].transform.z = transform.z;
        scene.layers[1].effects = effects;

        let saved = build_project(XML, &scene, &[swap], &[paste], |_| None).expect("saves");
        let bytes = write_package("p.xml", &saved).expect("zips");
        let package = crate::open_package_bytes(&bytes).expect("opens");
        let back = &package.scene;

        assert!(package.missing.is_empty(), "{:?}", package.missing);
        assert!(saved.xml.contains(r#"unknownThing="keep &amp; me""#));
        assert!(
            saved.xml.contains(r#"fillVideo="amproj:my_ clip.mp4""#),
            "{}",
            saved.xml
        );
        assert_eq!(back.media[0].mime.as_deref(), Some("video/mp4"));
        assert_eq!(package.media_for(&back.media[0]), Some(&[1u8, 2, 3][..]));
        assert_eq!(back.layers[0].transform, scene.layers[0].transform);
        assert_eq!(back.layers[1].fill, scene.layers[1].fill);
        assert_eq!(back.layers[1].transform, scene.layers[1].transform);
        assert_eq!(back.layers[1].effects, scene.layers[0].effects);
        let LayerKind::Text(text) = &back.layers[1].kind else {
            panic!("still text");
        };
        assert_eq!(text.content, "halo <kamu> & aku");
        assert_eq!(text.size.sample(0.0), 40.0);
    }

    #[test]
    fn a_bare_xml_gains_the_media_it_was_given() {
        let xml = r#"<scene width="10" height="10" totalTime="100"><shape id="1" startTime="0" endTime="100" fillType="media" fillImage="amproj:x.png" s=".rect"/></scene>"#;
        let scene = parse_scene(xml).expect("parses");
        let swap = Swap {
            uri: "amproj:x.png".into(),
            name: "mine.png".into(),
            mime: "image/png".into(),
            bytes: vec![5],
            dimensions: None,
            duration_us: None,
        };
        let saved = build_project(xml, &scene, &[swap], &[], |_| None).expect("saves");
        let package = crate::open_package_bytes(&write_package("p.xml", &saved).unwrap()).unwrap();
        assert_eq!(package.scene.media.len(), 1);
        assert_eq!(package.media_for(&package.scene.media[0]), Some(&[5u8][..]));
    }
}
