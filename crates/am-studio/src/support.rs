//! Which of a preset's effects Mota acts on, so that a picture that differs
//! from the app's can say why.
//!
//! This answers "is the effect read at all". One that is read but only roughly
//! right is not reported.

use am_core::scene::{Layer, LayerKind, Scene};
use am_render::{classify, EffectKind};

/// Effects answered outside both `classify` and the transform scripts.
const ELSEWHERE: [&str; 8] = [
    "com.alightcreative.effect.shakeparts",
    "com.alightcreative.effect.growparts",
    "com.alightcreative.effect.movealongpath",
    "com.alightcreative.effect.movealongpath2",
    "com.alightcreative.effect.movealongpath3",
    "com.alightcreative.effects.drawing.progress",
    "com.alightcreative.effects.drawing.strokecolor",
    "com.alightcreative.effects.drawing.stroketaper",
];

pub fn handled(id: &str) -> bool {
    am_core::transform_effects::is_transform_effect(id)
        || classify(id) != EffectKind::Unsupported
        || crate::raster::REPEAT_IDS.contains(&id)
        || ELSEWHERE.contains(&id)
}

/// The part of an effect id worth showing.
pub fn short_name(id: &str) -> String {
    id.rsplit('.').next().unwrap_or(id).replace('-', " ")
}

/// Every effect in the scene that is not acted on, with how many layers carry
/// it, the most used first. Layers inside groups and embedded scenes count.
pub fn unhandled(scene: &Scene) -> Vec<(String, usize)> {
    fn visit(layers: &[Layer], found: &mut Vec<(String, usize)>) {
        for layer in layers {
            let mut ids: Vec<&str> = layer
                .effects
                .iter()
                .map(|e| e.id.as_str())
                .filter(|id| !handled(id))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                match found.iter_mut().find(|(seen, _)| seen == id) {
                    Some((_, n)) => *n += 1,
                    None => found.push((id.to_string(), 1)),
                }
            }
            visit(&layer.children, found);
            if let LayerKind::Nested(inner) = &layer.kind {
                visit(&inner.layers, found);
            }
        }
    }
    let mut found = Vec::new();
    visit(&scene.layers, &mut found);
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_of_every_family_count_as_handled() {
        for id in [
            "com.alightcreative.effects.oscillate3",
            "com.alightcreative.effects.motionblur4",
            "com.alightcreative.effects.textspacing",
            "com.alightcreative.effects.repeat.grid",
            "com.alightcreative.effect.movealongpath2",
        ] {
            assert!(handled(id), "{id}");
        }
        assert!(!handled("com.alightcreative.effects.no-such-effect"));
    }

    #[test]
    fn unhandled_effects_are_found_inside_embedded_scenes() {
        let scene = am_import::parse_scene(
            r##"<scene width="10" height="10" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" s=".rect">
    <effect id="com.alightcreative.effects.exposure"/>
    <effect id="com.alightcreative.effects.mystery"/>
    <effect id="com.alightcreative.effects.mystery"/>
  </shape>
  <embedScene id="2" startTime="0" endTime="1000">
    <scene width="10" height="10" totalTime="1000" fps="30">
      <shape id="3" startTime="0" endTime="1000" s=".rect">
        <effect id="com.alightcreative.effects.mystery"/>
      </shape>
    </scene>
  </embedScene>
</scene>"##,
        )
        .expect("parses");
        assert_eq!(
            unhandled(&scene),
            vec![("com.alightcreative.effects.mystery".to_string(), 2)]
        );
    }
}
