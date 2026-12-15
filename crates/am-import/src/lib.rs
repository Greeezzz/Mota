//! Parses Alight Motion's `<scene>` XML into [`am_core::Scene`].
//!
//! The format is documented by the app's own exporter: a `<scene>` element
//! carrying media declarations and layers, where every animatable number is
//! either a plain `value="..."` attribute or a list of `<kf>` children.
//!
//! Design rules:
//! * Unknown elements and attributes are ignored, never fatal — presets from
//!   newer app versions must still open.
//! * Unknown effect ids are kept verbatim so the UI can report them as
//!   unsupported instead of silently dropping content.
//! * A keyframed property ignores its `value=` attribute, exactly like the app.

use am_core::keyframe::{Animated, Color, Keyframe};
use am_core::scene::{
    BrushContent, BrushStroke, Effect, Fill, Gradient, GradientKind, Layer, LayerKind, MediaRef,
    PropValue, Scene, TextAlign, TextContent, Transform, Edge, EdgeDirection, EdgeKind};
use am_core::Easing;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

pub mod package;
pub mod edit;
pub mod save;
pub use package::{open_package, open_package_bytes, Package};

#[derive(Debug)]
pub enum ImportError {
    Xml(String),
    Io(String),
    NotAScene,
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Xml(m) => write!(f, "malformed XML: {m}"),
            ImportError::Io(m) => write!(f, "io error: {m}"),
            ImportError::NotAScene => write!(f, "no <scene> element found"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Where an incoming `<kf>` should be attached.
#[derive(Debug, Clone, Copy, PartialEq)]
enum KfSink {
    EffectProp,
    Transform(&'static str),
    /// A channel of the layer's last `<border>` or `<shadow>`.
    Edge(&'static str),
    None,
}

/// The `<border>` or `<shadow>` element, if this is one Mota draws.
fn edge_from(name: &str, e: &quick_xml::events::BytesStart) -> Option<Edge> {
    if attr(e, "enabled").is_some_and(|v| v == "false") {
        return None;
    }
    let kind = match name {
        "border" => EdgeKind::Border,
        "shadow" => EdgeKind::Shadow,
        _ => return None,
    };
    let direction = match attr(e, "direction").as_deref() {
        Some("centered") => EdgeDirection::Centered,
        Some("outside") => EdgeDirection::Outside,
        Some("inside") => EdgeDirection::Inside,
        _ if kind == EdgeKind::Shadow => EdgeDirection::Outside,
        _ => EdgeDirection::Inside,
    };
    Some(Edge::new(kind, direction))
}

/// One channel element of a border or shadow. Its value may be on it, or come
/// after it as keyframes, which `sink` then collects.
fn edge_channel(stack: &mut [Layer], name: &str, e: &quick_xml::events::BytesStart) -> KfSink {
    let channel = match name {
        "color" => "color",
        "size" => "size",
        "alpha" | "opacity" => "alpha",
        "offset" => "offset",
        _ => return KfSink::None,
    };
    if let (Some(edge), Some(value)) = (
        stack.last_mut().and_then(|l| l.edges.last_mut()),
        attr(e, "value"),
    ) {
        match channel {
            "color" => {
                if let Some(c) = Color::from_hex(&value) {
                    edge.color = Animated::Static(c);
                }
            }
            "size" => edge.size = Animated::Static(value.trim().parse().unwrap_or(0.0)),
            "alpha" => edge.alpha = Animated::Static(value.trim().parse().unwrap_or(1.0)),
            _ => edge.offset = Animated::Static(point2(&value, [0.0, 0.0])),
        }
    }
    KfSink::Edge(channel)
}

fn push_edge_kf(edge: &mut Edge, channel: &str, k: RawKf) {
    match channel {
        "color" => {
            let v = Color::from_hex(&k.value).unwrap_or_default();
            keyframed(&mut edge.color).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "offset" => {
            let v = point2(&k.value, [0.0, 0.0]);
            keyframed(&mut edge.offset).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        _ => {
            let v = k.value.trim().parse().unwrap_or(0.0);
            let into = if channel == "size" {
                &mut edge.size
            } else {
                &mut edge.alpha
            };
            keyframed(into).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
    }
}

/// Transform channel name to the field it fills.
const TRANSFORM_SINKS: [(&str, &str); 7] = [
    ("location", "location"),
    ("scale", "scale"),
    ("rotation", "rotation"),
    ("anchor", "anchor"),
    ("opacity", "opacity"),
    ("skew", "skew"),
    ("z", "z"),
];

/// Reads an `<effect>` element onto the layer being built. Shared by the
/// `Start` and `Empty` arms: quick-xml reports `<effect .../>` as `Empty`, and
/// every `blend-*` effect has no parameters at all, so dropping the empty form
/// dropped all 24 of them.
fn push_effect(stack: &mut [Layer], e: &quick_xml::events::BytesStart) {
    if let Some(l) = stack.last_mut() {
        let id = attr(e, "id").unwrap_or_default();
        let locally_applied = attr(e, "locallyApplied")
            .map(|v| v == "true")
            .unwrap_or(false);
        l.effects.push(Effect {
            id,
            locally_applied,
            properties: Vec::new(),
        });
    }
}

/// Parses a scene document. Accepts a bare `<scene>` or a whole preset pack
/// (a root element containing many `<scene>` children) — in the latter case the
/// first scene is returned.
pub fn parse_scene(xml: &str) -> Result<Scene, ImportError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = false;

    let mut scene: Option<Scene> = None;
    // Precompositions: a `<scene>` nested inside an `<embedScene>` describes a
    // whole scene of its own. Its attributes must not be applied over the root's
    // — the root keeps its own size, fps and background — and its layers belong
    // to it, not to the document.
    // Each entry also remembers how deep the layer stack was when the
    // precomposition opened: anything deeper than that belongs to a group
    // inside it, anything at that depth belongs to the precomp itself.
    let mut nesting: Vec<(Scene, usize)> = Vec::new();
    let mut stack: Vec<Layer> = Vec::new();
    let mut text_buf = String::new();
    let mut in_text_content = false;
    // `<property>` means a shape parameter at layer level and an effect setting
    // inside `<effect>`; the two are told apart by this flag.
    let mut in_effect = false;
    // The width a stroke inherits when it does not carry its own: the
    // original writes it on the stroke's parent as often as on the path.
    let mut brush_width = 1.0f32;
    let mut sink = KfSink::None;
    // Inside `<border>` or `<shadow>`, `color` and `size` mean the edge's.
    let mut in_edge = false;

    loop {
        let ev = match reader.read_event() {
            Err(e) => return Err(ImportError::Xml(e.to_string())),
            Ok(e) => e,
        };
        match ev {
            Event::Eof => break,

            Event::Start(e) => {
                let name = tag_name(e.name().as_ref());
                if in_edge && name != "kf" {
                    sink = edge_channel(&mut stack, &name, &e);
                    continue;
                }
                match name.as_str() {
                    "border" | "shadow" => {
                        if let (Some(l), Some(edge)) = (stack.last_mut(), edge_from(&name, &e)) {
                            l.edges.push(edge);
                            in_edge = true;
                        }
                    }
                    "scene" => match scene.as_mut() {
                        Some(_) => nesting.push((scene_from_attrs(&e), stack.len())),
                        None => scene = Some(scene_from_attrs(&e)),
                    },
                    "media" => {
                        let target = nesting.last_mut().map(|(s, _)| s).or(scene.as_mut());
                        if let Some(s) = target {
                            s.media.push(media_from_attrs(&e));
                        }
                    }
                    // The soundtrack and the ruler's beat markers live on the
                    // scene, not on a layer: they are what "cut to the beat"
                    // presets are timed against.
                    "audio" => push_audio(&mut nesting, &mut scene, &e),
                    "bookmark" => push_bookmark(&mut nesting, &mut scene, &e),
                    "shape" | "text" | "group" | "brush" | "solid" | "image" | "embedScene"
                    | "nullobj" => {
                        stack.push(layer_from_attrs(&e, &name));
                    }
                    "location" | "scale" | "rotation" | "anchor" | "opacity" | "skew" | "z" => {
                        if let Some(l) = stack.last_mut() {
                            apply_transform_channel(l, &name, &e);
                        }
                        sink = TRANSFORM_SINKS
                            .iter()
                            .find(|(n, _)| *n == name)
                            .map(|(_, s)| KfSink::Transform(s))
                            .unwrap_or(KfSink::None);
                    }
                    "fillColor" => {
                        if let Some(l) = stack.last_mut() {
                            if let Some(c) = attr(&e, "value").and_then(|v| Color::from_hex(&v)) {
                                l.fill = Fill::Color(Animated::Static(c));
                            }
                        }
                    }
                    "gradient" => {
                        if let Some(l) = stack.last_mut() {
                            l.fill = Fill::Gradient(gradient_from_attrs(&e));
                        }
                    }
                    "path" => {
                        if let Some(l) = stack.last_mut() {
                            if let Some(d) = attr(&e, "d") {
                                // Inside a brush, a path is one stroke of the
                                // drawing; anywhere else it is the layer's own
                                // outline.
                                if let LayerKind::Brush(brush) = &mut l.kind {
                                    if let Some(poly) = am_core::path::parse(&d) {
                                        brush.strokes.push(BrushStroke {
                                            path: poly,
                                            width: brush_width,
                                        });
                                    }
                                } else {
                                    l.path = Some(d);
                                }
                            }
                        }
                    }
                    "brushStroke" | "brushPath" => {
                        if let Some(w) = attr_f32(&e, "width") {
                            brush_width = w;
                        }
                        if let (Some(l), Some(d)) = (stack.last_mut(), attr(&e, "d")) {
                            if let LayerKind::Brush(brush) = &mut l.kind {
                                if let Some(poly) = am_core::path::parse(&d) {
                                    brush.strokes.push(BrushStroke {
                                        path: poly,
                                        width: attr_f32(&e, "width").unwrap_or(brush_width),
                                    });
                                }
                            }
                        }
                    }
                    "effect" => {
                        in_effect = true;
                        push_effect(&mut stack, &e);
                    }
                    "property" => {
                        if let Some(l) = stack.last_mut() {
                            if let Some(eff) = l.effects.last_mut() {
                                let pname = attr(&e, "name").unwrap_or_default();
                                let ptype = attr(&e, "type").unwrap_or_else(|| "float".into());
                                let raw = attr(&e, "value").unwrap_or_default();
                                eff.properties
                                    .push((pname, prop_from(ptype_of(&ptype), &raw)));
                                sink = KfSink::EffectProp;
                            }
                        }
                    }
                    "content" => {
                        text_buf.clear();
                        in_text_content = true;
                    }
                    "size" => {
                        if let Some(l) = stack.last_mut() {
                            match &mut l.kind {
                                LayerKind::Text(t) => {
                                    if let Some(v) = attr_f32(&e, "value") {
                                        t.size = Animated::Static(v);
                                    }
                                }
                                // An intrinsic shape's `size` is its half-extent
                                // (see `rect.xml`: the path is `[-w,-h]..[w,h]`).
                                // Animated sizes arrive as `<kf>` children, which
                                // this arm does not see; those keep the fallback
                                // box.
                                _ => {
                                    let n = split_nums(&attr(&e, "value").unwrap_or_default());
                                    if n.len() >= 2 {
                                        l.shape_size = Some([n[0], n[1]]);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            Event::Empty(e) => {
                let name = tag_name(e.name().as_ref());
                if in_edge && name != "kf" {
                    edge_channel(&mut stack, &name, &e);
                    continue;
                }
                match name.as_str() {
                    // With nothing inside, it is the app's starting one.
                    "border" | "shadow" => {
                        if let (Some(l), Some(edge)) = (stack.last_mut(), edge_from(&name, &e)) {
                            l.edges.push(edge);
                        }
                    }
                    "effect" => {
                        in_effect = true;
                        push_effect(&mut stack, &e);
                    }
                    "media" => {
                        if let Some(s) = scene.as_mut() {
                            s.media.push(media_from_attrs(&e));
                        }
                    }
                    "audio" => push_audio(&mut nesting, &mut scene, &e),
                    "bookmark" => push_bookmark(&mut nesting, &mut scene, &e),
                    "location" | "scale" | "rotation" | "anchor" | "opacity" | "skew" | "z" => {
                        if let Some(l) = stack.last_mut() {
                            apply_transform_channel(l, &name, &e);
                        }
                    }
                    "fillColor" => {
                        if let Some(l) = stack.last_mut() {
                            if let Some(c) = attr(&e, "value").and_then(|v| Color::from_hex(&v)) {
                                l.fill = Fill::Color(Animated::Static(c));
                            }
                        }
                    }
                    "gradient" => {
                        if let Some(l) = stack.last_mut() {
                            l.fill = Fill::Gradient(gradient_from_attrs(&e));
                        }
                    }
                    "path" => {
                        if let Some(l) = stack.last_mut() {
                            if let Some(d) = attr(&e, "d") {
                                if let LayerKind::Brush(brush) = &mut l.kind {
                                    if let Some(poly) = am_core::path::parse(&d) {
                                        brush.strokes.push(BrushStroke {
                                            path: poly,
                                            width: attr_f32(&e, "width").unwrap_or(brush_width),
                                        });
                                    }
                                } else {
                                    l.path = Some(d);
                                }
                            }
                        }
                    }
                    "brushStroke" | "brushPath" => {
                        if let Some(w) = attr_f32(&e, "width") {
                            brush_width = w;
                        }
                        if let (Some(l), Some(d)) = (stack.last_mut(), attr(&e, "d")) {
                            if let LayerKind::Brush(brush) = &mut l.kind {
                                if let Some(poly) = am_core::path::parse(&d) {
                                    brush.strokes.push(BrushStroke {
                                        path: poly,
                                        width: attr_f32(&e, "width").unwrap_or(brush_width),
                                    });
                                }
                            }
                        }
                    }
                    "property" => {
                        let pname = attr(&e, "name").unwrap_or_default();
                        let ptype = attr(&e, "type").unwrap_or_else(|| "float".into());
                        let raw = attr(&e, "value").unwrap_or_default();
                        if let Some(l) = stack.last_mut() {
                            if in_effect {
                                if let Some(eff) = l.effects.last_mut() {
                                    eff.properties
                                        .push((pname.clone(), prop_from(ptype_of(&ptype), &raw)));
                                }
                            } else if pname == "cornerRadius" {
                                l.corner_radius = split_nums(&raw).first().copied();
                            } else if pname == "size" {
                                // An intrinsic shape's `size` is its half-extent
                                // (`rect.xml`: the path is `[-w,-h]..[w,h]`). Only
                                // `size` is read; the other params of each built-in
                                // shape are not needed until its script is written
                                // out as a path.
                                let n = split_nums(&raw);
                                if n.len() >= 2 {
                                    l.shape_size = Some([n[0], n[1]]);
                                }
                            }
                        }
                    }
                    "kf" => {
                        if let Some(k) = keyframe_from(&e) {
                            apply_keyframe(&mut stack, sink, k);
                        }
                    }
                    "shape" | "text" | "group" | "brush" | "solid" | "image" | "embedScene"
                    | "nullobj" => {
                        // A self-closing layer (`<shape ... />`) has no children.
                        let layer = layer_from_attrs(&e, &name);
                        attach_layer(&mut stack, &mut scene, &mut nesting, layer);
                    }
                    _ => {}
                }
            }

            Event::Text(t) => {
                if in_text_content {
                    text_buf.push_str(&t.unescape().unwrap_or_default());
                }
            }

            Event::End(e) => {
                let name = tag_name(e.name().as_ref());
                if in_edge {
                    match name.as_str() {
                        "border" | "shadow" => in_edge = false,
                        _ => {}
                    }
                    sink = KfSink::None;
                    continue;
                }
                match name.as_str() {
                    "content" => {
                        if let Some(l) = stack.last_mut() {
                            if let LayerKind::Text(t) = &mut l.kind {
                                t.content = text_buf.clone();
                            }
                        }
                        in_text_content = false;
                    }
                    "effect" => in_effect = false,
                    "shape" | "text" | "group" | "brush" | "solid" | "image" | "embedScene"
                    | "nullobj" => {
                        if let Some(done) = stack.pop() {
                            attach_layer(&mut stack, &mut scene, &mut nesting, done);
                        }
                        sink = KfSink::None;
                    }
                    "scene" => {
                        if let Some((inner, _)) = nesting.pop() {
                            if let Some(owner) = stack.last_mut() {
                                owner.kind = LayerKind::Nested(Box::new(inner));
                            }
                        }
                    }
                    "property" | "location" | "scale" | "rotation" | "anchor" | "opacity"
                    | "skew" | "z" => sink = KfSink::None,
                    _ => {}
                }
            }

            _ => {}
        }
    }

    let mut scene = scene.ok_or(ImportError::NotAScene)?;
    sort_all_keyframes(&mut scene);
    Ok(scene)
}

fn tag_name(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).to_string()
}

/// Puts a finished layer into its parent, or at the top level of the scene.
fn attach_layer(
    stack: &mut Vec<Layer>,
    scene: &mut Option<Scene>,
    nesting: &mut [(Scene, usize)],
    layer: Layer,
) {
    // Whichever scene is open — the innermost precomposition, or the document.
    if let Some((inner, depth)) = nesting.last_mut() {
        // A group inside the precomp still collects its own children.
        match stack.len().checked_sub(*depth) {
            Some(0) | None => inner.layers.push(layer),
            Some(_) => stack.last_mut().unwrap().children.push(layer),
        }
        return;
    }
    match stack.last_mut() {
        Some(parent) => parent.children.push(layer),
        None => {
            if let Some(s) = scene.as_mut() {
                s.layers.push(layer);
            }
        }
    }
}

fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.as_ref() == key.as_bytes() {
            // `&amp;` in the file is `&` in the value: a font is named
            // `googlefonts?name=Roboto&weight=700`.
            return Some(match a.unescape_value() {
                Ok(value) => value.into_owned(),
                Err(_) => String::from_utf8_lossy(&a.value).into_owned(),
            });
        }
    }
    None
}

fn attr_f32(e: &BytesStart<'_>, key: &str) -> Option<f32> {
    attr(e, key).and_then(|v| v.trim().parse().ok())
}

fn attr_i64(e: &BytesStart<'_>, key: &str) -> Option<i64> {
    attr(e, key).and_then(|v| v.trim().parse().ok())
}

/// Splits `"1.0,2.0"` (or a single number) into components.
fn split_nums(s: &str) -> Vec<f32> {
    s.split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect()
}

fn point2(s: &str, fallback: [f32; 2]) -> [f32; 2] {
    let v = split_nums(s);
    match v.len() {
        0 => fallback,
        1 => [v[0], v[0]],
        _ => [v[0], v[1]],
    }
}

fn point3(s: &str) -> [f32; 3] {
    let v = split_nums(s);
    match v.len() {
        0 => [0.0, 0.0, 0.0],
        1 => [v[0], v[0], v[0]],
        2 => [v[0], v[1], 0.0],
        _ => [v[0], v[1], v[2]],
    }
}

fn scene_from_attrs(e: &BytesStart<'_>) -> Scene {
    Scene {
        title: attr(e, "title"),
        width: attr_f32(e, "width").unwrap_or(1080.0),
        height: attr_f32(e, "height").unwrap_or(1080.0),
        export_width: attr_f32(e, "exportWidth"),
        export_height: attr_f32(e, "exportHeight"),
        bg_color: attr(e, "bgcolor")
            .and_then(|v| Color::from_hex(&v))
            .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0)),
        total_time_ms: attr_i64(e, "totalTime").unwrap_or(0),
        fps: attr(e, "fps")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(30.0),
        am_version: attr(e, "amver").and_then(|v| v.trim().parse().ok()),
        media: Vec::new(),
        layers: Vec::new(),
        audio: Vec::new(),
        bookmarks: Vec::new(),
        bookmark_names: Vec::new(),
    }
}

fn media_from_attrs(e: &BytesStart<'_>) -> MediaRef {
    MediaRef {
        uri: attr(e, "uri").unwrap_or_default(),
        filename: attr(e, "filename"),
        title: attr(e, "title"),
        mime: attr(e, "type"),
        size: attr(e, "size").and_then(|v| v.trim().parse().ok()),
        sig: attr(e, "sig"),
    }
}

fn layer_from_attrs(e: &BytesStart<'_>, tag: &str) -> Layer {
    let kind = match tag {
        "text" => LayerKind::Text(TextContent {
            content: String::new(),
            font: attr(e, "font"),
            size: Animated::Static(attr_f32(e, "size").unwrap_or(48.0)),
            wrap_width: attr_f32(e, "wrapWidth"),
            align: match attr(e, "align").as_deref() {
                Some("center") => TextAlign::Center,
                Some("right") => TextAlign::Right,
                _ => TextAlign::Left,
            },
        }),
        "group" => LayerKind::Group,
        "brush" => LayerKind::Brush(BrushContent::default()),
        "solid" => LayerKind::Solid,
        "nullobj" => LayerKind::Null,
        _ => LayerKind::Shape,
    };

    let fill = match attr(e, "fillType").as_deref() {
        Some("media") => Fill::Media {
            // A still arrives as `fillImage`, a movie as `fillVideo`.
            uri: attr(e, "fillImage")
                .or_else(|| attr(e, "fillVideo"))
                .unwrap_or_default(),
            cover: attr(e, "mediaFillMode").as_deref() == Some("fill"),
        },
        // A preset leaves `<fillColor>` out when the colour is the default,
        // white. A child `<fillColor>` or `<gradient>` replaces this.
        Some("color") => Fill::Color(Animated::Static(Color::rgba(1.0, 1.0, 1.0, 1.0))),
        _ => Fill::None,
    };

    Layer {
        parent: attr(e, "parent").and_then(|v| am_core::scene::layer_id(&v)),
        id: attr(e, "id")
            .and_then(|v| am_core::scene::layer_id(&v))
            .unwrap_or(0),
        label: attr(e, "label").unwrap_or_default(),
        start_time: attr_i64(e, "startTime").unwrap_or(0),
        end_time: attr_i64(e, "endTime").unwrap_or(0),
        in_time: attr_i64(e, "inTime").unwrap_or(0),
        speed: attr(e, "speed")
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(1.0, |v| v.min(64.0)),
        kind,
        shape_ref: attr(e, "s"),
        shape_size: None,
        corner_radius: None,
        path: None,
        transform: Transform::default(),
        fill,
        blend: attr(e, "blending")
            .map(|name| am_core::blend::Blend::from_attr(&name))
            .unwrap_or_default(),
        effects: Vec::new(),
        children: Vec::new(),
        hidden: attr(e, "hidden").map(|v| v == "true").unwrap_or(false),
        volume: attr(e, "volume")
            .and_then(|v| v.trim().parse::<f32>().ok())
            .map_or(1.0, |v| v.clamp(0.0, 2.0)),
        muted: attr(e, "muted").map(|v| v == "true").unwrap_or(false),
        edges: Vec::new(),
        clipping_mask: attr(e, "clippingMask")
            .map(|v| v == "true")
            .unwrap_or(false),
    }
}

fn scene_target<'a>(
    nesting: &'a mut [(Scene, usize)],
    scene: &'a mut Option<Scene>,
) -> Option<&'a mut Scene> {
    match nesting.last_mut() {
        Some((s, _)) => Some(s),
        None => scene.as_mut(),
    }
}

fn push_audio(nesting: &mut Vec<(Scene, usize)>, scene: &mut Option<Scene>, e: &BytesStart<'_>) {
    if let Some(s) = scene_target(nesting, scene) {
        s.audio.push(am_core::scene::AudioClip {
            label: attr(e, "label").unwrap_or_default(),
            src: attr(e, "src").unwrap_or_default(),
            start_time: attr_i64(e, "startTime").unwrap_or(0),
            end_time: attr_i64(e, "endTime").unwrap_or(0),
            in_time: attr_i64(e, "inTime").unwrap_or(0),
        });
    }
}

fn push_bookmark(nesting: &mut Vec<(Scene, usize)>, scene: &mut Option<Scene>, e: &BytesStart<'_>) {
    if let Some(s) = scene_target(nesting, scene) {
        if let Some(t) = attr(e, "t").and_then(|v| v.trim().parse::<f64>().ok()) {
            s.bookmarks.push(t);
            s.bookmark_names.push(attr(e, "label").unwrap_or_default());
        }
    }
}

fn gradient_from_attrs(e: &BytesStart<'_>) -> Gradient {
    Gradient {
        kind: match attr(e, "type").as_deref() {
            Some("radial") => GradientKind::Radial,
            Some("sweep") => GradientKind::Sweep,
            _ => GradientKind::Linear,
        },
        start_color: attr(e, "startColor")
            .and_then(|v| Color::from_hex(&v))
            .unwrap_or_default(),
        end_color: attr(e, "endColor")
            .and_then(|v| Color::from_hex(&v))
            .unwrap_or_default(),
        start: attr(e, "start")
            .map(|v| point2(&v, [0.0, 0.0]))
            .unwrap_or([0.0, 0.0]),
        end: attr(e, "end")
            .map(|v| point2(&v, [1.0, 1.0]))
            .unwrap_or([1.0, 1.0]),
    }
}

/// The value type a `<property type="...">` declares.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PropType {
    Float,
    Int,
    Point,
    Vec3,
    Color,
    Bool,
    Text,
}

fn ptype_of(t: &str) -> PropType {
    match t {
        "int" => PropType::Int,
        "vec2" | "point" => PropType::Point,
        "vec3" | "xyz" | "orient" | "quat" => PropType::Vec3,
        "color" => PropType::Color,
        // The files spell the same switch three ways; all three are `true`
        // or `false` and none of them is a number.
        "bool" | "boolean" | "switch" => PropType::Bool,
        "string" | "media" => PropType::Text,
        _ => PropType::Float,
    }
}

fn prop_from(t: PropType, raw: &str) -> PropValue {
    match t {
        PropType::Float => PropValue::Float(Animated::Static(raw.trim().parse().unwrap_or(0.0))),
        PropType::Int => PropValue::Int(Animated::Static(raw.trim().parse().unwrap_or(0.0))),
        PropType::Point => PropValue::Point(Animated::Static(point2(raw, [0.0, 0.0]))),
        PropType::Vec3 => PropValue::Vec3(Animated::Static(point3(raw))),
        PropType::Color => {
            PropValue::Color(Animated::Static(Color::from_hex(raw).unwrap_or_default()))
        }
        PropType::Bool => PropValue::Bool(raw.trim() == "true"),
        PropType::Text => PropValue::Text(raw.to_string()),
    }
}

fn apply_transform_channel(layer: &mut Layer, name: &str, e: &BytesStart<'_>) {
    let Some(raw) = attr(e, "value") else { return };
    match name {
        "location" => {
            layer.transform.location = Animated::Static(point2(&raw, [0.0, 0.0]));
            // The third number is depth: distance away from the camera.
            if let Some(&z) = split_nums(&raw).get(2) {
                layer.transform.z = Animated::Static(z);
            }
        }
        "scale" => layer.transform.scale = Animated::Static(point2(&raw, [1.0, 1.0])),
        "anchor" => layer.transform.anchor = Animated::Static(point2(&raw, [0.0, 0.0])),
        "rotation" => {
            layer.transform.rotation = Animated::Static(raw.trim().parse().unwrap_or(0.0))
        }
        "opacity" => layer.transform.opacity = Animated::Static(raw.trim().parse().unwrap_or(1.0)),
        "skew" => layer.transform.skew = Animated::Static(raw.trim().parse().unwrap_or(0.0)),
        "z" => layer.transform.z = Animated::Static(raw.trim().parse().unwrap_or(0.0)),
        _ => {}
    }
}

struct RawKf {
    time: f32,
    value: String,
    easing: Easing,
}

fn keyframe_from(e: &BytesStart<'_>) -> Option<RawKf> {
    let time: f32 = attr(e, "t").and_then(|v| v.trim().parse().ok())?;
    let value = attr(e, "v").unwrap_or_default();
    let easing = attr(e, "e")
        .map(|s| Easing::from_serialized(&s))
        .unwrap_or(Easing::Linear);
    Some(RawKf {
        time,
        value,
        easing,
    })
}

fn apply_keyframe(stack: &mut [Layer], sink: KfSink, k: RawKf) {
    let Some(layer) = stack.last_mut() else {
        return;
    };
    match sink {
        KfSink::EffectProp => {
            if let Some(eff) = layer.effects.last_mut() {
                if let Some((_, prop)) = eff.properties.last_mut() {
                    push_kf(prop, k);
                }
            }
        }
        KfSink::Transform(channel) => push_transform_kf(&mut layer.transform, channel, k),
        KfSink::Edge(channel) => {
            if let Some(edge) = layer.edges.last_mut() {
                push_edge_kf(edge, channel, k);
            }
        }
        KfSink::None => {}
    }
}

fn push_kf(prop: &mut PropValue, k: RawKf) {
    match prop {
        PropValue::Float(a) | PropValue::Int(a) => {
            let v = k.value.trim().parse::<f32>().unwrap_or(0.0);
            keyframed(a).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        PropValue::Point(a) => {
            let v = point2(&k.value, [0.0, 0.0]);
            keyframed(a).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        PropValue::Vec3(a) => {
            let v = point3(&k.value);
            keyframed(a).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        PropValue::Color(a) => {
            let v = Color::from_hex(&k.value).unwrap_or_default();
            keyframed(a).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        _ => {}
    }
}

fn push_transform_kf(t: &mut Transform, channel: &str, k: RawKf) {
    match channel {
        "location" => {
            let v = point2(&k.value, [0.0, 0.0]);
            if let Some(&z) = split_nums(&k.value).get(2) {
                keyframed(&mut t.z).push(Keyframe::new(k.time, z).with_easing(k.easing.clone()));
            }
            keyframed(&mut t.location).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "scale" => {
            let v = point2(&k.value, [1.0, 1.0]);
            keyframed(&mut t.scale).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "anchor" => {
            let v = point2(&k.value, [0.0, 0.0]);
            keyframed(&mut t.anchor).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "rotation" => {
            let v = k.value.trim().parse().unwrap_or(0.0);
            keyframed(&mut t.rotation).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "opacity" => {
            let v = k.value.trim().parse().unwrap_or(1.0);
            keyframed(&mut t.opacity).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "skew" => {
            let v = k.value.trim().parse().unwrap_or(0.0);
            keyframed(&mut t.skew).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        "z" => {
            let v = k.value.trim().parse().unwrap_or(0.0);
            keyframed(&mut t.z).push(Keyframe::new(k.time, v).with_easing(k.easing));
        }
        _ => {}
    }
}

/// Converts a static channel into an empty keyframed one, ready to receive keys.
fn keyframed<T>(a: &mut Animated<T>) -> &mut Vec<Keyframe<T>> {
    if !matches!(a, Animated::Keyframed(_)) {
        *a = Animated::Keyframed(Vec::new());
    }
    match a {
        Animated::Keyframed(v) => v,
        Animated::Static(_) => unreachable!(),
    }
}

fn sort_all_keyframes(scene: &mut Scene) {
    fn sort<T>(a: &mut Animated<T>) {
        if let Animated::Keyframed(v) = a {
            v.sort_by(|x, y| {
                x.time
                    .partial_cmp(&y.time)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
    }
    fn sort_prop(p: &mut PropValue) {
        match p {
            PropValue::Float(a) | PropValue::Int(a) => sort(a),
            PropValue::Point(a) => sort(a),
            PropValue::Vec3(a) => sort(a),
            PropValue::Color(a) => sort(a),
            _ => {}
        }
    }
    fn sort_transform(t: &mut Transform) {
        sort(&mut t.location);
        sort(&mut t.scale);
        sort(&mut t.rotation);
        sort(&mut t.anchor);
        sort(&mut t.opacity);
        sort(&mut t.skew);
        sort(&mut t.z);
        // A flat layer's location keys all carry z = 0: that is not animation.
        if !t.z.keyframes().is_empty() && t.z.keyframes().iter().all(|k| k.value == 0.0) {
            t.z = Animated::Static(0.0);
        }
    }
    fn visit(l: &mut Layer) {
        sort_transform(&mut l.transform);
        for e in &mut l.edges {
            sort(&mut e.color);
            sort(&mut e.size);
            sort(&mut e.alpha);
            sort(&mut e.offset);
        }
        for e in &mut l.effects {
            for (_, p) in &mut e.properties {
                sort_prop(p);
            }
        }
        for c in &mut l.children {
            visit(c);
        }
    }
    for l in &mut scene.layers {
        visit(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESET: &str = r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="t" width="1080" height="1080" exportWidth="1920" exportHeight="1080"
       bgcolor="#FF000000" totalTime="6033" fps="30" amver="146" ffver="101">
  <media uri="am-internal:///9969FE59A1E2.png" filename="9969FE59A1E2.PNG" title="Spin"
         type="image/png" size="41569" sig="9969FE59A1E2"/>
  <shape id="1" label="Spin" startTime="0" endTime="2033" fillType="media"
         fillImage="am-internal:///9969FE59A1E2.png">
    <transform>
      <location value="540.000000,540.000000"/>
      <scale value="1.566733,1.566733"/>
    </transform>
    <effect id="com.alightcreative.effects.shake2" locallyApplied="true">
      <property name="alpha" type="float" value="0.800000"/>
      <property name="angle" type="float">
        <kf t="0.000000" v="0.000000"/>
        <kf t="0.370820" v="57.799999"/>
        <kf t="0.983768" v="0.000000" e="cubicBezier 0.5558544 0.0 1.0 1.0"/>
      </property>
    </effect>
    <path d="M -540.0 -540.0L 540.0 -540.0L 540.0 540.0L -540.0 540.0Z"/>
  </shape>
  <text id="2" label="Count" startTime="2034" endTime="4033" fillType="color"
        size="48.000000" font="googlefonts?name=Roboto&amp;weight=400" wrapWidth="632" align="center">
    <transform>
      <location value="540.000000,540.000000"/>
    </transform>
    <fillColor value="#FF7F7F7F"/>
    <content>1000000</content>
  </text>
</scene>"##;

    /// A brush layer carries its strokes, each with the width it was drawn at,
    /// and a brush's `<path>` is a stroke rather than the layer's outline.
    #[test]
    fn a_brush_layer_keeps_its_strokes() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <brush id="1" label="ink" startTime="0" endTime="1000" fillType="color">
    <fillColor value="#FF112233"/>
    <brushStrokes>
      <brushPath width="6.0">
        <path d="M -20 -10 L 20 -10"/>
        <path d="M -20 10 L 20 10"/>
      </brushPath>
    </brushStrokes>
  </brush>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let LayerKind::Brush(brush) = &scene.layers[0].kind else {
            panic!("not a brush layer");
        };
        assert_eq!(brush.strokes.len(), 2, "two paths, two strokes");
        assert_eq!(
            brush.strokes[0].width, 6.0,
            "the width came from the parent"
        );
        assert_eq!(brush.strokes[0].path.points.len(), 2);
        assert_eq!(brush.strokes[1].path.points[1], [20.0, 10.0]);
        assert!(scene.layers[0].path.is_none(), "not the layer's outline");
    }

    #[test]
    fn a_layer_carries_its_blend_mode() {
        let scene = parse_scene(
            r##"<scene title="blend" width="1080" height="1080" totalTime="2032" fps="30">
  <shape id="1" label="a" startTime="0" endTime="2032" fillType="color" blending="multiply" s=".rect">
    <fillColor value="#ffa0985f" />
    <property name="size" type="vec2" value="100.0,100.0" />
  </shape>
  <shape id="2" label="b" startTime="0" endTime="2032" fillType="color" blending="hue" s=".rect">
    <fillColor value="#ffa0985f" />
    <property name="size" type="vec2" value="100.0,100.0" />
  </shape>
</scene>"##,
        )
        .expect("parses");
        assert_eq!(scene.layers[0].blend, am_core::Blend::Multiply);
        assert_eq!(scene.layers[1].blend, am_core::Blend::Hue);
    }

    /// A movie layer names its media with `fillVideo`, not `fillImage`. Reading
    /// only the image attribute left every video layer pointing at nothing.
    #[test]
    fn a_video_layer_resolves_its_media() {
        let scene = parse_scene(
            r##"<scene title="video" width="1080" height="1080" totalTime="3465" fps="30">
  <media uri="amproj:VID.mp4" filename="VID.mp4" type="video/mp4" duration="10008000" sig="26B09C13" width="1024" height="576" />
  <shape id="1" label="vid" startTime="0" endTime="3465" fillType="media" fillVideo="amproj:VID.mp4" outTime="3465" mediaFillMode="fill" s=".rect">
    <property name="size" type="vec2" value="540.0,303.5" />
  </shape>
</scene>"##,
        )
        .expect("parses");
        match &scene.layers[0].fill {
            am_core::Fill::Media { uri, .. } => assert_eq!(uri, "amproj:VID.mp4"),
            other => panic!("expected media fill, got {other:?}"),
        }
    }

    #[test]
    fn the_soundtrack_and_its_beat_markers_are_kept() {
        let scene = parse_scene(
            r##"<scene title="audio" width="1080" height="1080" totalTime="2899" fps="30">
  <media uri="amproj:song.mp4" filename="song.mp4" type="video/mp4" sig="F461BC6E" />
  <bookmark t="550" />
  <bookmark t="1050" />
  <audio id="7" label="song.mp4" startTime="0" endTime="2899" src="amproj:song.mp4" outTime="2899" />
</scene>"##,
        )
        .expect("parses");
        assert_eq!(scene.audio.len(), 1);
        assert_eq!(scene.audio[0].src, "amproj:song.mp4");
        assert_eq!(scene.audio[0].end_time, 2899);
        assert_eq!(scene.bookmarks, vec![550.0, 1050.0]);
    }

    /// The mask project: an `<embedScene>` wrapping its own `<scene>`. The
    /// inner layers belong to the precomposition, not to the document.
    #[test]
    fn an_embed_scene_keeps_its_own_layers() {
        let scene = parse_scene(
            r##"<scene title="mask" width="1080" height="1080" bgcolor="#ffd8d8d8" totalTime="2032" fps="30">
  <embedScene id="1" label="kelompok" startTime="0" endTime="2032" fillType="intrinsic">
    <transform><location value="540.0,540.0,0.0" /></transform>
    <fillColor value="#ff000000" />
    <scene title="" width="1080" height="1080" bgcolor="#00000000" totalTime="2032" fps="30">
      <shape id="2" label="plate" startTime="0" endTime="2032" fillType="color" s=".roundrect">
        <fillColor value="#ffbf6cd2" />
        <property name="size" type="vec2" value="100.0,100.0" />
        <property name="cornerRadius" type="float" value="25.0" />
      </shape>
      <shape id="3" label="mask" startTime="0" endTime="2032" fillType="color" blending="exclude" s=".rect">
        <fillColor value="#ff91d45b" />
        <property name="size" type="vec2" value="100.0,100.0" />
      </shape>
    </scene>
  </embedScene>
</scene>"##,
        )
        .expect("parses");

        assert_eq!(scene.layers.len(), 1, "one top-level layer");
        match &scene.layers[0].kind {
            am_core::LayerKind::Nested(inner) => {
                assert_eq!(inner.layers.len(), 2, "both shapes land in the precomp");
                assert_eq!(inner.layers[0].corner_radius, Some(25.0));
                assert_eq!(inner.layers[1].blend, am_core::Blend::Erase);
            }
            other => panic!("expected a nested scene, got {other:?}"),
        }
    }

    #[test]
    fn parses_scene_header() {
        let s = parse_scene(PRESET).unwrap();
        assert_eq!(s.title.as_deref(), Some("t"));
        assert_eq!(s.width, 1080.0);
        assert_eq!(s.height, 1080.0);
        assert_eq!(s.export_width, Some(1920.0));
        assert_eq!(s.total_time_ms, 6033);
        assert_eq!(s.fps, 30.0);
        assert_eq!(s.am_version, Some(146));
        assert_eq!(s.frame_count(), 181);
    }

    #[test]
    fn parses_media_and_hash() {
        let s = parse_scene(PRESET).unwrap();
        assert_eq!(s.media.len(), 1);
        assert_eq!(s.media[0].mime.as_deref(), Some("image/png"));
        assert_eq!(s.media[0].size, Some(41569));
        assert_eq!(s.media[0].content_hash(), Some("9969FE59A1E2"));
    }

    #[test]
    fn parses_layers_with_windows() {
        let s = parse_scene(PRESET).unwrap();
        assert_eq!(s.layers.len(), 2);
        assert_eq!(s.layers[0].id, 1);
        assert_eq!(s.layers[0].start_time, 0);
        assert_eq!(s.layers[0].end_time, 2033);
        assert_eq!(s.layers[0].duration_ms(), 2033);
    }

    #[test]
    fn parses_transform_channels() {
        let s = parse_scene(PRESET).unwrap();
        let t = s.layers[0].transform.sample(0.5);
        assert!((t.location[0] - 540.0).abs() < 1e-3);
        assert!((t.scale[0] - 1.566733).abs() < 1e-5);
        assert_eq!(t.opacity, 1.0);
    }

    #[test]
    fn parses_media_fill_and_path() {
        let s = parse_scene(PRESET).unwrap();
        assert!(matches!(s.layers[0].fill, Fill::Media { .. }));
        assert!(s.layers[0]
            .path
            .as_deref()
            .unwrap_or("")
            .starts_with("M -540.0"));
    }

    #[test]
    fn parses_effect_properties_and_keyframes() {
        let s = parse_scene(PRESET).unwrap();
        let eff = s.layers[0]
            .effect("com.alightcreative.effects.shake2")
            .unwrap();
        assert!(eff.locally_applied);
        assert_eq!(eff.properties.len(), 2);

        let alpha = eff.prop("alpha").unwrap();
        assert!(!alpha.is_animated());
        assert!((alpha.as_float_at(0.5) - 0.8).abs() < 1e-6);

        let angle = eff.prop("angle").unwrap();
        assert!(angle.is_animated());
        assert!((angle.as_float_at(0.0) - 0.0).abs() < 1e-3);
        assert!((angle.as_float_at(0.370820) - 57.8).abs() < 1e-2);
    }

    #[test]
    fn keyframe_easing_survives_parsing() {
        let s = parse_scene(PRESET).unwrap();
        let eff = s.layers[0]
            .effect("com.alightcreative.effects.shake2")
            .unwrap();
        match eff.prop("angle").unwrap() {
            PropValue::Float(Animated::Keyframed(kfs)) => {
                assert_eq!(kfs.len(), 3);
                assert_eq!(kfs[0].easing, Easing::Linear);
                assert!(matches!(kfs[2].easing, Easing::CubicBezier { .. }));
            }
            other => panic!("expected keyframed float, got {other:?}"),
        }
    }

    #[test]
    fn parses_text_layer_content_and_style() {
        let s = parse_scene(PRESET).unwrap();
        match &s.layers[1].kind {
            LayerKind::Text(t) => {
                assert_eq!(t.content, "1000000");
                assert_eq!(t.align, TextAlign::Center);
                assert_eq!(t.wrap_width, Some(632.0));
                assert!(t.font.as_deref().unwrap_or("").contains("Roboto"));
            }
            other => panic!("expected text layer, got {other:?}"),
        }
    }

    #[test]
    fn parses_fill_color() {
        let s = parse_scene(PRESET).unwrap();
        match &s.layers[1].fill {
            Fill::Color(Animated::Static(c)) => {
                assert!((c.r - 0x7f as f32 / 255.0).abs() < 1e-4);
                assert!((c.a - 1.0).abs() < 1e-6);
            }
            other => panic!("expected color fill, got {other:?}"),
        }
    }

    #[test]
    fn keyframes_are_sorted_after_parsing() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="x" startTime="0" endTime="1000" fillType="color">
    <effect id="e" locallyApplied="true">
      <property name="mag" type="float">
        <kf t="0.8" v="80"/>
        <kf t="0.2" v="20"/>
        <kf t="0.5" v="50"/>
      </property>
    </effect>
  </shape>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        match s.layers[0].effects[0].prop("mag").unwrap() {
            PropValue::Float(Animated::Keyframed(kfs)) => {
                let times: Vec<f32> = kfs.iter().map(|k| k.time).collect();
                assert_eq!(times, vec![0.2, 0.5, 0.8]);
            }
            other => panic!("expected keyframed, got {other:?}"),
        }
    }

    #[test]
    fn nested_groups_are_nested() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <group id="1" label="g" startTime="0" endTime="1000" fillType="color">
    <shape id="2" label="a" startTime="0" endTime="1000" fillType="color"/>
    <shape id="3" label="b" startTime="0" endTime="1000" fillType="color"/>
  </group>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        assert_eq!(s.layers.len(), 1);
        assert_eq!(s.layers[0].children.len(), 2);
        assert_eq!(s.all_layers().len(), 3);
    }

    #[test]
    fn a_tall_scene_keeps_its_height() {
        let s = parse_scene(
            r##"<scene width="1080" height="1920" totalTime="1000" fps="60" bgcolor="#ffffffff"
        precompose="dynamicResolution" retime="freeze" retimeAdaptFPS="false"></scene>"##,
        )
        .unwrap();
        assert_eq!((s.width, s.height), (1080.0, 1920.0));
    }

    #[test]
    fn a_nested_scene_keeps_its_own_size_and_layers() {
        let xml = r##"<scene width="1080" height="1920" totalTime="5000" fps="60">
  <shape id="1" startTime="0" endTime="5000" fillType="color"/>
  <embedScene id="2" startTime="0" endTime="5000">
    <transform><location value="540,960"/></transform>
    <scene width="1080" height="1080" totalTime="1000" fps="30">
      <shape id="3" startTime="0" endTime="1000" fillType="color"/>
    </scene>
  </embedScene>
</scene>"##;
        let s = parse_scene(xml).unwrap();

        // The root's own attributes must survive the precomposition.
        assert_eq!((s.width, s.height), (1080.0, 1920.0));
        assert_eq!(s.fps, 60.0);
        assert_eq!(s.layers.len(), 2, "one shape and one embedScene");

        // ...and the precomp's layers belong to it, not to the document.
        match &s.layers[1].kind {
            LayerKind::Nested(inner) => {
                assert_eq!((inner.width, inner.height), (1080.0, 1080.0));
                assert_eq!(inner.layers.len(), 1);
                assert_eq!(inner.layers[0].id, 3);
            }
            other => panic!("expected a nested scene, got {other:?}"),
        }
    }

    #[test]
    fn clipping_mask_is_read_only_when_present() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color"/>
  <shape id="2" startTime="0" endTime="1000" fillType="color" clippingMask="true"/>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        assert!(!s.layers[0].clipping_mask, "absent means off");
        assert!(s.layers[1].clipping_mask);
    }

    #[test]
    fn gradient_layers_parse() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="g" startTime="0" endTime="1000" fillType="gradient">
    <gradient type="linear" startColor="#FF17467A" endColor="#FF00FFB5"
              start="0.0,0.0" end="1.0,1.0"/>
  </shape>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        match &s.layers[0].fill {
            Fill::Gradient(g) => {
                assert_eq!(g.kind, GradientKind::Linear);
                assert!((g.end[0] - 1.0).abs() < 1e-6);
            }
            other => panic!("expected gradient, got {other:?}"),
        }
    }

    #[test]
    fn unknown_effects_and_elements_are_kept_not_fatal() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="x" startTime="0" endTime="1000" fillType="color">
    <effect id="com.example.brand.new" locallyApplied="false">
      <property name="thing" type="float" value="3.0"/>
    </effect>
    <futureElement foo="bar"/>
  </shape>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        assert_eq!(s.layers[0].effects[0].id, "com.example.brand.new");
        assert!(!s.layers[0].effects[0].locally_applied);
        assert!((s.layers[0].effects[0].float_at("thing", 0.0).unwrap() - 3.0).abs() < 1e-6);
    }

    /// Layers in a real preset rarely carry a `<path>`: they name a built-in
    /// shape and give it a `size`. Reading neither leaves the renderer with a
    /// placeholder box a fifth of the frame wide, so the whole preset draws as
    /// small tiles instead of full-screen pictures.
    #[test]
    fn a_built_in_shape_keeps_its_size_parameter() {
        const XML: &str = r#"<scene width="1080" height="1920" totalTime="1000" fps="60">
  <shape id="1" label="pic" startTime="0" endTime="1000" fillType="media" s=".rect">
    <effect id="com.alightcreative.effects.lift" locallyApplied="false">
      <property name="fill" type="float" value="0.0"/>
    </effect>
    <property name="size" type="vec2" value="540.000000,960.000000"/>
  </shape>
</scene>"#;
        let scene = parse_scene(XML).expect("parses");
        let layer = &scene.layers[0];
        assert_eq!(layer.shape_ref.as_deref(), Some(".rect"));
        // Half-extents: the rect spans -size..+size, i.e. the whole 1080x1920.
        assert_eq!(layer.shape_size, Some([540.0, 960.0]));
        // A `<property>` inside `<effect>` is still an effect setting, not a
        // shape parameter — the two share a tag name.
        assert_eq!(layer.effects[0].properties.len(), 1);
        assert_eq!(layer.effects[0].properties[0].0, "fill");
    }

    #[test]
    fn missing_scene_is_an_error() {
        assert!(matches!(
            parse_scene("<html></html>"),
            Err(ImportError::NotAScene)
        ));
    }

    /// `<effect .../>` is a self-closing element, which quick-xml reports as
    /// `Empty` rather than `Start`. All 24 `blend-*` effects have no parameters,
    /// so every one of them is written this way — when the `Empty` arm did not
    /// know about effects, they were silently dropped and the layer rendered
    /// unaltered.
    #[test]
    fn an_effect_without_properties_still_attaches() {
        const XML: &str = r#"<scene title="t" width="10" height="10" totalTime="100" fps="30">
  <shape id="1" label="a">
    <effect id="com.alightcreative.effects.blend-darken" locallyApplied="true"/>
    <effect id="com.alightcreative.effects.invert" locallyApplied="false">
      <property name="invertRed" type="float" value="0.0"/>
    </effect>
  </shape>
</scene>"#;
        let scene = parse_scene(XML).expect("parses");
        let effects = &scene.layers[0].effects;
        assert_eq!(effects.len(), 2, "the self-closing effect must survive");
        assert_eq!(effects[0].id, "com.alightcreative.effects.blend-darken");
        assert!(effects[0].locally_applied);
        assert!(!effects[1].locally_applied);
        assert_eq!(effects[1].properties.len(), 1, "properties still bind");
    }

    #[test]
    fn transform_channels_can_be_keyframed() {
        let xml = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="x" startTime="0" endTime="1000" fillType="color">
    <transform>
      <location>
        <kf t="0.0" v="0,0"/>
        <kf t="1.0" v="100,200"/>
      </location>
    </transform>
  </shape>
</scene>"##;
        let s = parse_scene(xml).unwrap();
        let t = s.layers[0].transform.sample(0.5);
        assert!((t.location[0] - 50.0).abs() < 1e-3);
        assert!((t.location[1] - 100.0).abs() < 1e-3);
    }

    #[test]
    fn a_thirteen_digit_parent_is_still_found() {
        let scene = parse_scene(
            r#"<scene width="100" height="100" totalTime="1000">
                 <nullobj id="9971397251102" startTime="0" endTime="1000"></nullobj>
                 <shape id="9971397251096" parent="9971397251102" startTime="0" endTime="1000"></shape>
               </scene>"#,
        )
        .expect("parses");
        let chain = am_core::scene::parent_chain(&scene.layers, &scene.layers[1]);
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].id, scene.layers[0].id);
    }

    #[test]
    fn null_objects_and_parenting_are_read() {
        let scene = parse_scene(
            r#"<scene width="100" height="100" totalTime="1000" fps="30">
                 <nullobj id="7" label="Null 1" startTime="0" endTime="500">
                   <transform><location value="50,50"/></transform>
                 </nullobj>
                 <shape id="8" parent="7" startTime="0" endTime="1000">
                   <transform><location value="1,2"/></transform>
                 </shape>
               </scene>"#,
        )
        .expect("parses");
        assert_eq!(scene.layers.len(), 2);
        assert!(matches!(scene.layers[0].kind, LayerKind::Null));
        assert_eq!(scene.layers[1].parent, Some(7));
        assert_eq!(scene.layers[0].transform.sample(0.0).location, [50.0, 50.0]);
        assert_eq!(scene.layers[1].transform.sample(0.0).location, [1.0, 2.0]);
    }

    #[test]
    fn a_colour_fill_without_a_colour_is_white() {
        let scene = parse_scene(
            r#"<scene width="100" height="100"><shape id="1" startTime="0" endTime="1000" fillType="color" s=".rect"></shape></scene>"#,
        )
        .expect("parses");
        match &scene.layers[0].fill {
            Fill::Color(c) => {
                let c = c.sample(0.0);
                assert_eq!((c.r, c.g, c.b, c.a), (1.0, 1.0, 1.0, 1.0));
            }
            other => panic!("expected a colour, got {other:?}"),
        }
    }

    #[test]
    fn the_third_location_number_is_depth() {
        let scene = parse_scene(
            r#"<scene width="100" height="100">
                <shape id="1" startTime="0" endTime="1000"><transform><location value="1,2,30"/></transform></shape>
                <shape id="2" startTime="0" endTime="1000"><transform><location><kf t="0" v="0,0,0"/><kf t="1" v="0,0,-50"/></location></transform></shape>
                <shape id="3" startTime="0" endTime="1000"><transform><location><kf t="0" v="0,0,0"/><kf t="1" v="5,5,0"/></location></transform></shape>
            </scene>"#,
        )
        .expect("parses");
        assert_eq!(scene.layers[0].transform.sample(0.0).z, 30.0);
        assert_eq!(scene.layers[1].transform.sample(1.0).z, -50.0);
        assert!(scene.layers[2].transform.z.keyframes().is_empty());
    }

    #[test]
    fn a_border_and_a_shadow_are_read_apart_from_the_text() {
        let xml = r##"<scene width="100" height="100" totalTime="1000">
  <text id="1" startTime="0" endTime="1000" size="18.0" fillType="color">
    <shadow direction="outside"><size value="15.000000" /></shadow>
    <border direction="outside"><color value="#ffff0000" /><size><kf t="0" v="2" /><kf t="1" v="8" /></size></border>
    <content>halo</content>
  </text>
  <shape id="2" startTime="0" endTime="1000" fillType="color" s=".rect"><shadow /><fillColor value="#ff00ff00" /></shape>
</scene>"##;
        let scene = parse_scene(xml).expect("parses");
        let text = &scene.layers[0];
        assert_eq!(text.edges.len(), 2);
        assert_eq!(text.edges[0].size, Animated::Static(15.0));
        assert_eq!(text.edges[0].offset, Animated::Static([3.0, 3.0]));
        assert_eq!(text.edges[1].kind, EdgeKind::Border);
        assert_eq!(text.edges[1].size.keyframes().len(), 2);
        match &text.kind {
            LayerKind::Text(t) => {
                assert_eq!(t.content, "halo");
                assert_eq!(t.size, Animated::Static(18.0));
            }
            other => panic!("{other:?}"),
        }
        let shape = &scene.layers[1];
        assert_eq!(shape.edges.len(), 1);
        assert!(matches!(shape.fill, Fill::Color(_)));
    }
}

#[cfg(test)]
mod attribute_tests {
    #[test]
    fn an_escaped_ampersand_in_an_attribute_is_read_back() {
        let element = quick_xml::events::BytesStart::from_content(
            r#"text font="googlefonts?name=Roboto&amp;weight=700""#,
            4,
        );
        assert_eq!(
            super::attr(&element, "font").as_deref(),
            Some("googlefonts?name=Roboto&weight=700")
        );
    }
}
