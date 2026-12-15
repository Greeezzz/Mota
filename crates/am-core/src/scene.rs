//! The scene document model, shaped after Alight Motion's `<scene>` XML.
//!
//! A scene holds media references, layers (shape / text / group / brush /
//! solid / nested scene) and each layer carries a transform, fill and a stack
//! of effects. Everything numeric that can animate is stored as
//! [`Animated`](crate::keyframe::Animated).

use crate::keyframe::{Animated, Color};

/// A media entry declared in `<media>`. The `uri` is usually
/// `am-internal:///<sha1>` and the actual bytes live in the project package.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaRef {
    pub uri: String,
    pub filename: Option<String>,
    pub title: Option<String>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    /// SHA-1 of the file content, used by the app as a cache key.
    pub sig: Option<String>,
}

impl MediaRef {
    /// The `am-internal:///HASH.ext` form reduces to its content hash.
    pub fn content_hash(&self) -> Option<&str> {
        self.sig.as_deref().or_else(|| {
            self.uri
                .strip_prefix("am-internal:///")
                .map(|s| s.split('.').next().unwrap_or(s))
        })
    }
}

/// How a layer paints its interior.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Fill {
    #[default]
    None,
    Color(Animated<Color>),
    Gradient(Gradient),
    Media {
        uri: String,
        /// `mediaFillMode="fill"`: keep the picture's proportions and crop what
        /// does not fit, instead of stretching it to the layer's box. The
        /// difference only shows on media whose shape differs from the box, but
        /// that is exactly the case when someone swaps in their own photo.
        cover: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub start_color: Color,
    pub end_color: Color,
    /// Normalized coordinates inside the layer's box.
    pub start: [f32; 2],
    pub end: [f32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GradientKind {
    #[default]
    Linear,
    Radial,
    Sweep,
}

/// An animated transform channel set. Units match the XML: `location` and
/// `anchor` in scene pixels, `scale` as a multiplier, `rotation` in degrees,
/// `opacity` in 0..=1.
#[derive(Debug, Clone, PartialEq)]
pub struct Transform {
    pub location: Animated<[f32; 2]>,
    pub scale: Animated<[f32; 2]>,
    pub rotation: Animated<f32>,
    pub anchor: Animated<[f32; 2]>,
    pub opacity: Animated<f32>,
    pub skew: Animated<f32>,
    pub z: Animated<f32>,
}

impl Default for Transform {
    /// The identity transform: scale 1, opacity 1, everything else zero.
    fn default() -> Self {
        Self {
            location: Animated::Static([0.0, 0.0]),
            scale: Animated::Static([1.0, 1.0]),
            rotation: Animated::Static(0.0),
            anchor: Animated::Static([0.0, 0.0]),
            opacity: Animated::Static(1.0),
            skew: Animated::Static(0.0),
            z: Animated::Static(0.0),
        }
    }
}

impl Transform {
    /// Resolved transform at a normalized layer-local time.
    pub fn sample(&self, t: f32) -> TransformSample {
        TransformSample {
            location: self.location.sample(t),
            scale: self.scale.sample(t),
            rotation: self.rotation.sample(t),
            anchor: self.anchor.sample(t),
            opacity: self.opacity.sample(t),
            skew: self.skew.sample(t),
            z: self.z.sample(t),
        }
    }
}

/// The layers `layer` is parented to, outermost first, so their transforms can
/// be applied in that order. A missing id ends the chain, and the length cap
/// keeps a file with a parenting loop from hanging.
pub fn parent_chain<'a>(siblings: &'a [Layer], layer: &Layer) -> Vec<&'a Layer> {
    let mut chain: Vec<&Layer> = Vec::new();
    let mut next = layer.parent;
    while let Some(id) = next {
        if chain.len() >= siblings.len() {
            break;
        }
        let Some(found) = siblings.iter().find(|l| l.id == id) else {
            break;
        };
        chain.push(found);
        next = found.parent;
    }
    chain.reverse();
    chain
}

/// A layer's `id` or `parent` attribute as the number layers are known by.
///
/// Newer versions of the app write 13-digit ids. Only the low 32 bits are kept,
/// and every reader has to cut them the same way or a child cannot find its
/// parent.
pub fn layer_id(text: &str) -> Option<u32> {
    text.trim().parse::<i64>().ok().map(|id| id as u32)
}

/// A transform flattened to concrete numbers at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformSample {
    pub location: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
    pub anchor: [f32; 2],
    pub opacity: f32,
    pub skew: f32,
    pub z: f32,
}

impl Default for TransformSample {
    fn default() -> Self {
        Self {
            location: [0.0, 0.0],
            scale: [1.0, 1.0],
            rotation: 0.0,
            anchor: [0.0, 0.0],
            opacity: 1.0,
            skew: 0.0,
            z: 0.0,
        }
    }
}

/// One `<property>` inside an `<effect>`.
#[derive(Debug, Clone, PartialEq)]
pub enum PropValue {
    Float(Animated<f32>),
    Int(Animated<f32>),
    Point(Animated<[f32; 2]>),
    Vec3(Animated<[f32; 3]>),
    Color(Animated<Color>),
    Bool(bool),
    Text(String),
    Media(String),
}

impl PropValue {
    pub fn as_float_at(&self, t: f32) -> f32 {
        match self {
            PropValue::Float(a) | PropValue::Int(a) => a.sample(t),
            PropValue::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }

    pub fn as_point_at(&self, t: f32) -> [f32; 2] {
        match self {
            PropValue::Point(a) => a.sample(t),
            PropValue::Vec3(a) => {
                let v = a.sample(t);
                [v[0], v[1]]
            }
            PropValue::Float(a) => [a.sample(t), a.sample(t)],
            _ => [0.0, 0.0],
        }
    }

    /// All three components, for the effects that place a shape in space.
    /// Reading a two-component property here gives the point with `z` zero.
    pub fn as_vec3_at(&self, t: f32) -> [f32; 3] {
        match self {
            PropValue::Vec3(a) => a.sample(t),
            PropValue::Point(a) => {
                let v = a.sample(t);
                [v[0], v[1], 0.0]
            }
            PropValue::Float(a) => [a.sample(t), a.sample(t), a.sample(t)],
            _ => [0.0, 0.0, 0.0],
        }
    }

    /// The colour a property holds, or opaque black when it holds none — the
    /// default the effect definitions themselves use for their colour params.
    pub fn as_color_at(&self, t: f32) -> Color {
        match self {
            PropValue::Color(a) => a.sample(t),
            _ => Color::rgba(0.0, 0.0, 0.0, 1.0),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            PropValue::Float(_) => "float",
            PropValue::Int(_) => "int",
            PropValue::Point(_) => "point",
            PropValue::Vec3(_) => "vec3",
            PropValue::Color(_) => "color",
            PropValue::Bool(_) => "bool",
            PropValue::Text(_) => "string",
            PropValue::Media(_) => "media",
        }
    }

    pub fn is_animated(&self) -> bool {
        match self {
            PropValue::Float(a) | PropValue::Int(a) => a.is_animated(),
            PropValue::Point(a) => a.is_animated(),
            PropValue::Vec3(a) => a.is_animated(),
            PropValue::Color(a) => a.is_animated(),
            _ => false,
        }
    }
}

/// An effect instance on a layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub id: String,
    /// The attribute as the file has it. Either way the effect works on the
    /// layer's own picture, never on what is below (that takes `lift` or a
    /// blend effect); the `true` ones run first.
    pub locally_applied: bool,
    pub properties: Vec<(String, PropValue)>,
}

impl Effect {
    pub fn prop(&self, name: &str) -> Option<&PropValue> {
        self.properties
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }

    pub fn float_at(&self, name: &str, t: f32) -> Option<f32> {
        self.prop(name).map(|p| p.as_float_at(t))
    }

    pub fn point_at(&self, name: &str, t: f32) -> Option<[f32; 2]> {
        self.prop(name).map(|p| p.as_point_at(t))
    }
}

/// What kind of content a layer draws.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LayerKind {
    /// A vector shape. `shape` is the short reference from `s=".star"`; when
    /// absent the layer uses its explicit `path`.
    #[default]
    Shape,
    Text(TextContent),
    Group,
    /// A freehand drawing: one layer, many strokes. The strokes are what the
    /// original calls `brushPath`s, each with its own width.
    Brush(BrushContent),
    Solid,
    /// `<nullobj>`: draws nothing. It exists to carry a transform that the
    /// layers naming it in `parent` follow.
    Null,
    /// A nested scene embedded via `<embedScene>`.
    Nested(Box<Scene>),
}

/// The strokes of one brush layer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BrushContent {
    pub strokes: Vec<BrushStroke>,
}

/// One stroke: a polyline in the layer's own coordinates, and how wide it was
/// drawn. `width` is in the same units as the points.
#[derive(Debug, Clone, PartialEq)]
pub struct BrushStroke {
    pub path: crate::path::PolyPath,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextContent {
    pub content: String,
    pub font: Option<String>,
    pub size: Animated<f32>,
    pub wrap_width: Option<f32>,
    pub align: TextAlign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// One `<shape>`, `<text>`, `<group>`, `<brush>` or `<solid>` element.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub id: u32,
    /// `parent="<id>"`: the sibling whose transform this layer's own transform
    /// is relative to.
    pub parent: Option<u32>,
    pub label: String,
    /// Milliseconds from the scene start.
    pub start_time: i64,
    pub end_time: i64,
    /// `inTime`: where in its own footage the layer is at `start_time`, for
    /// video and precompositions. A layer cut at the front has moved it on.
    pub in_time: i64,
    /// `speed`: how fast the footage runs against the scene, 1.0 as recorded.
    /// Zero holds one frame (a freeze). Only footage — video and
    /// precompositions — reads it.
    pub speed: f32,
    pub kind: LayerKind,
    /// Short shape reference such as `".star"`; also carries a blend-mode
    /// integer for non-shape layers, which is why it stays a string.
    pub shape_ref: Option<String>,
    /// `cornerRadius` of a `.roundrect`, in the same units as `shape_size`.
    pub corner_radius: Option<f32>,
    /// `size` param of an intrinsic shape (`s=".rect"`), in scene units.
    /// The path of every built-in shape is written in terms of half-extents —
    /// `.rect` is `[-w,-h] .. [w,h]` — so a 540x960 rect covers a 1080x1920
    /// canvas exactly. `None` when the shape carries no size or draws its own
    /// `<path>` instead.
    pub shape_size: Option<[f32; 2]>,
    pub path: Option<String>,
    pub transform: Transform,
    pub fill: Fill,
    /// `blending="screen"`: how this layer combines with what is beneath it.
    pub blend: crate::blend::Blend,
    pub effects: Vec<Effect>,
    pub children: Vec<Layer>,
    pub hidden: bool,
    /// `volume`: how loud a video layer's own sound is, 1.0 as recorded.
    pub volume: f32,
    /// `muted="true"`: the layer's own sound is left out.
    pub muted: bool,
    /// `clippingMask="true"`: this layer only shows where the layer below it
    /// shows. The original applies it to the element underneath, i.e. the
    /// previous sibling in z-order, not to the whole composite.
    pub clipping_mask: bool,
    /// `<border>` and `<shadow>`: what is drawn around the layer's own shape.
    pub edges: Vec<Edge>,
}

/// Where a border sits against the outline it follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EdgeDirection {
    #[default]
    Inside,
    Centered,
    Outside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    Border,
    Shadow,
}

/// One `<border>` or `<shadow>`. Sizes and offsets are in project pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub kind: EdgeKind,
    pub direction: EdgeDirection,
    pub color: Animated<Color>,
    /// Border width, or how soft a shadow is.
    pub size: Animated<f32>,
    pub alpha: Animated<f32>,
    pub offset: Animated<[f32; 2]>,
}

impl Edge {
    /// What the app starts one with; the file only writes what differs.
    pub fn new(kind: EdgeKind, direction: EdgeDirection) -> Self {
        let (color, size, offset) = match kind {
            EdgeKind::Shadow => (Color::rgba(0.0, 0.0, 0.0, 1.0), 4.0, [3.0, 3.0]),
            EdgeKind::Border => (
                Color::rgba(1.0, 1.0, 1.0, 1.0),
                if direction == EdgeDirection::Centered {
                    4.0
                } else {
                    6.0
                },
                [0.0, 0.0],
            ),
        };
        Self {
            kind,
            direction,
            color: Animated::Static(color),
            size: Animated::Static(size),
            alpha: Animated::Static(1.0),
            offset: Animated::Static(offset),
        }
    }
}

impl Layer {
    pub fn duration_ms(&self) -> i64 {
        (self.end_time - self.start_time).max(0)
    }

    /// Layer-local time in **seconds** since the layer started, for an absolute
    /// scene time in milliseconds.
    ///
    /// Keyframe `t` values are seconds on the layer's own clock — a trimmed
    /// layer keeps the keyframes it was authored with, so they routinely run
    /// past `endTime` (a 232 ms layer in a real preset carries keyframes out to
    /// 6 s). Normalising to the window instead would clamp every one of those
    /// to the last value and the layer would stand still, which is what a
    /// 15-second preset full of keyframes looked like: one static frame.
    /// Returns `None` when the layer is not visible at that instant.
    /// Position inside this layer's window, as a **fraction** 0.0 ..= 1.0.
    ///
    /// A keyframe's `t` is a fraction of the layer's own window, not seconds.
    /// The sample preset animates a 6.565 s photograph with keyframes at
    /// 0.334 .. 0.999; in the app's own render of it the fade-in finishes at
    /// about 1 s and the zoom runs from about 2.2 s to 4.2 s, which is exactly
    /// those fractions of 6.565 s. Read as seconds, the whole move happened
    /// inside the first second and the picture then sat still for five.
    pub fn local_time(&self, scene_ms: f64) -> Option<f32> {
        if scene_ms < self.start_time as f64 || scene_ms > self.end_time as f64 {
            return None;
        }
        let window = (self.end_time - self.start_time) as f32;
        if window <= 0.0 {
            return Some(0.0);
        }
        Some((((scene_ms - self.start_time as f64) as f32) / window).clamp(0.0, 1.0))
    }

    /// Like [`Layer::local_time`], but holds the first or last moment outside
    /// the window: a parent keeps placing its children after it has ended.
    pub fn held_time(&self, scene_ms: f64) -> f32 {
        let clamped = scene_ms.clamp(
            self.start_time as f64,
            self.end_time.max(self.start_time) as f64,
        );
        self.local_time(clamped).unwrap_or(0.0)
    }

    /// Seconds since this layer started, for the effect scripts that count in
    /// seconds (`fade`'s `inTime`, `swing2`'s phase).
    pub fn local_seconds(&self, scene_ms: f64) -> f64 {
        ((scene_ms - self.start_time as f64) / 1000.0).max(0.0)
    }

    /// Where a keyframe's `t` sits on the scene clock.
    ///
    /// `t` is a fraction of this layer's own window (see `local_time`), and a
    /// trimmed layer keeps keyframes outside 0..1, so the result can fall
    /// before the start or past the end - which is exactly where the marker
    /// belongs on the timeline.
    pub fn keyframe_ms(&self, t: f32) -> f64 {
        self.start_time as f64 + t as f64 * self.duration_ms() as f64
    }

    /// The inverse: a scene time as a keyframe `t`.
    ///
    /// Deliberately not clamped to 0..1: a preset may carry keyframes outside
    /// the layer window (a trimmed layer keeps what it was authored with), and
    /// nudging the last keyframe later would otherwise be a silent no-op.
    pub fn keyframe_t(&self, scene_ms: f64) -> f32 {
        let window = self.duration_ms() as f64;
        if window <= 0.0 {
            return 0.0;
        }
        ((scene_ms - self.start_time as f64) / window) as f32
    }

    /// Milliseconds into the layer's own footage.
    pub fn source_ms(&self, scene_ms: f64) -> f64 {
        ((scene_ms - self.start_time as f64).max(0.0) * self.speed as f64 + self.in_time as f64)
            .max(0.0)
    }

    /// Walks this layer and all descendants.
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Layer)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }

    pub fn effect(&self, id: &str) -> Option<&Effect> {
        self.effects.iter().find(|e| e.id == id)
    }
}

/// A whole project: one `<scene>` element.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub title: Option<String>,
    pub width: f32,
    pub height: f32,
    pub export_width: Option<f32>,
    pub export_height: Option<f32>,
    pub bg_color: Color,
    /// Total duration in milliseconds (the XML `totalTime` attribute).
    pub total_time_ms: i64,
    pub fps: f32,
    /// Format version, e.g. 146 / 166 / 106. Presets from 5.x use 106-108.
    pub am_version: Option<u32>,
    pub media: Vec<MediaRef>,
    pub layers: Vec<Layer>,
    /// `<audio>` clips. Parsed so a project keeps its soundtrack and so the
    /// timeline knows where it sits; mixing it into the export is separate work.
    pub audio: Vec<AudioClip>,
    /// `<bookmark t="550"/>` in milliseconds — the beat markers the editor puts
    /// on the ruler, which is what "cut to the beat" presets are built around.
    pub bookmarks: Vec<f64>,
    /// The name of each bookmark, in the same order; empty when it has none.
    pub bookmark_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioClip {
    pub label: String,
    /// Media reference, usually `amproj:<file>`.
    pub src: String,
    pub start_time: i64,
    pub end_time: i64,
    /// Where playback starts inside the file, in milliseconds.
    pub in_time: i64,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            title: None,
            width: 1080.0,
            height: 1080.0,
            export_width: None,
            export_height: None,
            bg_color: Color::rgba(0.0, 0.0, 0.0, 1.0),
            total_time_ms: 0,
            fps: 30.0,
            am_version: None,
            media: Vec::new(),
            layers: Vec::new(),
            audio: Vec::new(),
            bookmarks: Vec::new(),
            bookmark_names: Vec::new(),
        }
    }
}

impl Scene {
    pub fn duration_ms(&self) -> i64 {
        self.total_time_ms
    }

    pub fn duration_secs(&self) -> f64 {
        self.total_time_ms as f64 / 1000.0
    }

    pub fn frame_count(&self) -> i64 {
        (self.duration_secs() * self.fps as f64).round() as i64
    }

    /// Every layer in the scene, depth first.
    pub fn all_layers(&self) -> Vec<&Layer> {
        let mut out = Vec::new();
        for l in &self.layers {
            l.walk(&mut |x| out.push(x));
        }
        out
    }

    /// Layers visible at an absolute time in milliseconds.
    pub fn layers_at(&self, scene_ms: f64) -> Vec<&Layer> {
        self.all_layers()
            .into_iter()
            .filter(|l| l.local_time(scene_ms).is_some())
            .collect()
    }

    /// Distinct effect ids used in this scene, with how often they appear.
    pub fn effect_usage(&self) -> Vec<(String, usize)> {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for layer in self.all_layers() {
            for e in &layer.effects {
                match counts.iter_mut().find(|(id, _)| *id == e.id) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((e.id.clone(), 1)),
                }
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframe::Keyframe;

    fn layer(start: i64, end: i64) -> Layer {
        Layer {
            parent: None,
            id: 1,
            label: "l".into(),
            start_time: start,
            end_time: end,
            in_time: 0,
            speed: 1.0,
            kind: LayerKind::Shape,
            shape_ref: None,
            shape_size: None,
            corner_radius: None,
            path: None,
            transform: Transform::default(),
            fill: Fill::None,
            blend: crate::blend::Blend::Normal,
            effects: Vec::new(),
            children: Vec::new(),
            hidden: false,
            volume: 1.0,
            muted: false,
            clipping_mask: false,
            edges: Vec::new(),
        }
    }

    #[test]
    fn parent_chain_runs_outermost_first_and_survives_loops() {
        let mut a = layer(0, 1000);
        a.id = 1;
        let mut b = layer(0, 1000);
        b.id = 2;
        b.parent = Some(1);
        let mut c = layer(0, 1000);
        c.id = 3;
        c.parent = Some(2);
        let all = vec![a.clone(), b.clone(), c.clone()];
        let ids: Vec<u32> = parent_chain(&all, &c).iter().map(|l| l.id).collect();
        assert_eq!(ids, [1, 2]);

        a.parent = Some(2);
        let looped = vec![a, b, c];
        assert!(parent_chain(&looped, &looped[2]).len() <= looped.len());
    }

    #[test]
    fn a_parent_holds_its_pose_outside_its_window() {
        let l = layer(2000, 4000);
        assert_eq!(l.held_time(0.0), 0.0);
        assert_eq!(l.held_time(3000.0), 0.5);
        assert_eq!(l.held_time(9000.0), 1.0);
    }

    #[test]
    fn local_time_is_a_fraction_of_the_layer_window() {
        let l = layer(2000, 4000);
        assert_eq!(l.local_time(1500.0), None);
        assert_eq!(l.local_time(2000.0), Some(0.0));
        assert_eq!(l.local_time(3000.0), Some(0.5));
        assert_eq!(l.local_time(4000.0), Some(1.0));
        assert_eq!(l.local_time(4001.0), None);
        // A short layer gets the same 0..1, so its keyframes read the same way.
        assert_eq!(layer(0, 250).local_time(125.0), Some(0.5));
        assert_eq!(l.local_seconds(3000.0), 1.0);
    }

    #[test]
    fn zero_length_layer_samples_at_zero() {
        let l = layer(1000, 1000);
        assert_eq!(l.local_time(1000.0), Some(0.0));
    }

    #[test]
    fn default_transform_is_identity() {
        let t = Transform::default().sample(0.5);
        assert_eq!(t.scale, [1.0, 1.0]);
        assert_eq!(t.opacity, 1.0);
        assert_eq!(t.rotation, 0.0);
    }

    #[test]
    fn scene_reports_frames_from_duration() {
        let mut s = Scene::default();
        s.total_time_ms = 6033;
        s.fps = 30.0;
        assert!((s.duration_secs() - 6.033).abs() < 1e-9);
        assert_eq!(s.frame_count(), 181);
    }

    #[test]
    fn layers_at_filters_by_window() {
        let mut s = Scene::default();
        s.layers = vec![layer(0, 1000), layer(2001, 4000)];
        assert_eq!(s.layers_at(500.0).len(), 1);
        assert_eq!(s.layers_at(3000.0).len(), 1);
        // 1500ms falls in the gap between the two layers.
        assert_eq!(s.layers_at(1500.0).len(), 0);
        // Windows are inclusive on both ends, like the app's timeline.
        assert_eq!(s.layers_at(0.0).len(), 1);
        assert_eq!(s.layers_at(1000.0).len(), 1);
        assert_eq!(s.layers_at(1001.0).len(), 0);
        assert_eq!(s.layers_at(2001.0).len(), 1);
        assert_eq!(s.layers_at(4000.0).len(), 1);
        assert_eq!(s.layers_at(4001.0).len(), 0);
    }

    #[test]
    fn nested_layers_are_walked() {
        let mut parent = layer(0, 1000);
        parent.children = vec![layer(0, 1000), layer(0, 1000)];
        let mut s = Scene::default();
        s.layers = vec![parent];
        assert_eq!(s.all_layers().len(), 3);
    }

    #[test]
    fn effect_usage_counts_and_sorts() {
        let mut l = layer(0, 1000);
        let e = |id: &str| Effect {
            id: id.to_string(),
            locally_applied: true,
            properties: vec![(
                "mag".into(),
                PropValue::Float(Animated::Keyframed(vec![
                    Keyframe::new(0.0, 0.0),
                    Keyframe::new(1.0, 100.0),
                ])),
            )],
        };
        l.effects = vec![e("a"), e("b"), e("a")];
        let mut s = Scene::default();
        s.layers = vec![l];
        assert_eq!(
            s.effect_usage(),
            vec![("a".to_string(), 2), ("b".to_string(), 1)]
        );
    }

    #[test]
    fn media_hash_extraction() {
        let m = MediaRef {
            uri: "am-internal:///9969FE59A1E2.png".into(),
            filename: None,
            title: None,
            mime: None,
            size: None,
            sig: None,
        };
        assert_eq!(m.content_hash(), Some("9969FE59A1E2"));
    }
}
