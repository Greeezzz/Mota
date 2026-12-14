//! What a preset lets you swap: its photos, videos, soundtrack and words.
//!
//! A shared project is used by putting your own things where its author's were,
//! so these are gathered into one list instead of being hunted layer by layer.
//! A bare XML carries no media at all; its slots are the same, just empty.

use am_core::scene::{Fill, Layer, LayerKind, Scene};
use am_media::MediaStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Photo,
    Video,
    Audio,
}

/// One media file the project uses, however many layers show it.
#[derive(Clone, Debug)]
pub struct Slot {
    pub uri: String,
    pub name: String,
    pub kind: SlotKind,
    /// Whether there are bytes behind it.
    pub filled: bool,
    pub uses: usize,
    /// The layer to select for it. For media inside a precomposition this is
    /// the precomposition, which is what the layer list shows. Sound has none.
    pub layer: Option<u32>,
    /// When it first appears, on the project's own clock.
    pub at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct TextSlot {
    pub layer: u32,
    pub text: String,
    pub at_ms: i64,
}

/// The file name a media URI ends in.
pub fn file_name(uri: &str) -> &str {
    let last = uri.rsplit('/').next().unwrap_or(uri);
    last.split_once(':').map_or(last, |(_, name)| name)
}

fn kind_from_name(name: &str) -> SlotKind {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "mp4" | "mov" | "m4v" | "webm" | "mkv" | "3gp") {
        SlotKind::Video
    } else {
        SlotKind::Photo
    }
}

/// Every picture and video in timeline order, then the sound.
pub fn media_slots(scene: &Scene, media: &MediaStore) -> Vec<Slot> {
    fn walk(
        layers: &[Layer],
        offset: i64,
        owner: Option<u32>,
        media: &MediaStore,
        out: &mut Vec<(String, Slot)>,
    ) {
        for layer in layers {
            let at = offset + layer.start_time;
            let target = owner.unwrap_or(layer.id);
            if let Fill::Media { uri, .. } = &layer.fill {
                if let Some(key) = media.key_of(uri) {
                    if let Some((_, slot)) = out.iter_mut().find(|(k, _)| *k == key) {
                        slot.uses += 1;
                        if at < slot.at_ms {
                            slot.at_ms = at;
                            slot.layer = Some(target);
                        }
                    } else {
                        let name = file_name(uri).to_string();
                        let kind = match media.kind_of(uri) {
                            Some(true) => SlotKind::Video,
                            Some(false) => SlotKind::Photo,
                            None => kind_from_name(&name),
                        };
                        out.push((
                            key,
                            Slot {
                                uri: uri.clone(),
                                name,
                                kind,
                                filled: media.bytes(uri).is_some(),
                                uses: 1,
                                layer: Some(target),
                                at_ms: at,
                            },
                        ));
                    }
                }
            }
            walk(&layer.children, offset, owner, media, out);
            if let LayerKind::Nested(inner) = &layer.kind {
                walk(&inner.layers, at, Some(target), media, out);
            }
        }
    }
    let mut found = Vec::new();
    walk(&scene.layers, 0, None, media, &mut found);
    let mut slots: Vec<Slot> = found.into_iter().map(|(_, slot)| slot).collect();
    slots.sort_by_key(|slot| slot.at_ms);
    for clip in &scene.audio {
        if clip.src.is_empty() || slots.iter().any(|s| s.kind == SlotKind::Audio) {
            continue;
        }
        slots.push(Slot {
            uri: clip.src.clone(),
            name: file_name(&clip.src).to_string(),
            kind: SlotKind::Audio,
            filled: media.bytes(&clip.src).is_some(),
            uses: 1,
            layer: None,
            at_ms: clip.start_time,
        });
    }
    slots
}

/// The text layers that can be selected and retyped, in timeline order.
pub fn text_slots(scene: &Scene) -> Vec<TextSlot> {
    let mut out: Vec<TextSlot> = scene
        .all_layers()
        .into_iter()
        .filter_map(|layer| match &layer.kind {
            LayerKind::Text(text) => Some(TextSlot {
                layer: layer.id,
                text: text.content.lines().collect::<Vec<_>>().join(" "),
                at_ms: layer.start_time,
            }),
            _ => None,
        })
        .collect();
    out.sort_by_key(|slot| slot.at_ms);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_import::parse_scene;

    const XML: &str = r#"<scene width="100" height="100" totalTime="4000">
        <audio id="9" startTime="0" endTime="4000" src="amproj:song.mp4" />
        <shape id="1" startTime="2000" endTime="3000" fillType="media" fillImage="amproj:a.png" s=".rect"></shape>
        <shape id="2" startTime="500" endTime="900" fillType="media" fillImage="amproj:a.png" s=".rect"></shape>
        <embedScene id="3" startTime="1000" endTime="3000" fillType="intrinsic">
          <scene width="100" height="100" totalTime="2000">
            <shape id="4" startTime="100" endTime="900" fillType="media" fillVideo="amproj:b.mp4" s=".rect"></shape>
          </scene>
        </embedScene>
        <text id="5" startTime="0" endTime="900" fillType="color"><content>halo
dunia</content></text>
    </scene>"#;

    #[test]
    fn one_slot_per_file_in_timeline_order_and_empty_without_media() {
        let scene = parse_scene(XML).expect("parses");
        let slots = media_slots(&scene, &MediaStore::new());
        let names: Vec<_> = slots.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a.png", "b.mp4", "song.mp4"]);
        assert_eq!((slots[0].uses, slots[0].at_ms, slots[0].layer), (2, 500, Some(2)));
        // Inside a precomposition: the outer layer, on the outer clock.
        assert_eq!((slots[1].at_ms, slots[1].layer), (1100, Some(3)));
        assert_eq!(slots[1].kind, SlotKind::Video);
        assert_eq!(slots[2].kind, SlotKind::Audio);
        assert!(slots.iter().all(|s| !s.filled));
        assert_eq!(text_slots(&scene)[0].text, "halo dunia");
    }

    #[test]
    fn putting_a_file_in_an_empty_slot_fills_it() {
        let scene = parse_scene(XML).expect("parses");
        let mut media = MediaStore::new();
        assert!(media.replace("amproj:a.png", Some("image/png"), vec![1, 2, 3]));
        let slots = media_slots(&scene, &media);
        assert!(slots[0].filled && !slots[1].filled);
        assert_eq!(media.snapshot().bytes("amproj:a.png"), Some(&[1u8, 2, 3][..]));
    }
}
