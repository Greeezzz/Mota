# Effect catalogue

`effects.json` describes the 315 effect definitions that Alight Motion ships in
its own APK (`assets/effects/*.xml`), reduced to the facts a reimplementation
needs to build a UI:

```json
{
  "file": "shake2.xml",
  "id": "com.alightcreative.effects.shake2",
  "name": "@am:string/effect_shake_name",
  "category": "transform",
  "internal": false,
  "auto_transform": true,
  "has_shader": false,
  "has_script": true,
  "multi_pass": false,
  "params": [
    { "type": "spinner", "id": "mag", "default": "50" }
  ]
}
```

## What is in here

Only interface facts: effect ids, display-name resource keys, categories,
parameter ids, parameter types and default values. These are the strings that
appear in a preset's `<effect id="...">` and `<property name="...">`, so any tool
that reads or writes preset files needs them.

## What is not in here

No shader source, no script source, no thumbnails, no compiled code, no assets.
The GLSL bodies and the JS effect scripts stay in the app; this project
reimplements behaviour from the documented parameter contract instead.

## Provenance

Extracted by parsing the asset XML of a locally installed copy of the app
(`com.alightcreative.motion` 5.0.273.1028425) for interoperability, in the spirit
of 17 U.S.C. §1201(f). Regenerate with:

```bash
python tools/extract_effects.py /path/to/base.apk
```

Alight Motion is a trademark of Alight Creative, Inc. This project is
unaffiliated with and not endorsed by them.
