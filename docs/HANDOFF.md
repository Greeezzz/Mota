# Serah-terima pekerjaan efek

Buat siapa pun yang lanjut dari sini. Isinya: di mana kode masing-masing bagian,
cara menambah satu efek, jebakan yang sudah dibayar mahal, dan apa yang sengaja
belum dikerjakan.

## Peta kode

| crate | isi |
|---|---|
| `am-core` | `scene.rs` (model: `Scene`, `Layer`, `Effect`, `PropValue`), `keyframe.rs` (easing, `kf t` = fraksi window layer), `transform_effects.rs` (efek yang mengubah transform/opacity layer, bukan piksel), `blend.rs` (24 mode blend + `Erase`), `easing.rs` (bezier, simplex) |
| `am-import` | parser XML `.alight` → `Scene`; juga `embedScene`, `audio`, `bookmark`, `mediaFillMode`, `blending` |
| `am-render` | `lib.rs` (`EffectKind`, `PixelEffect`, `classify()`), `color.rs` (satu modul WGSL, satu `case` per efek, `ColorKind`), `blur.rs` (gaussian 4 pass) |
| `am-text` | layout + raster teks (`layout`, `layout_styled`, `shape_tracked`) |
| `am-media` | decode gambar/video, cache per hash |
| `am-studio` | `raster.rs` (renderer: sampler, poligon, komposit, efek per layer), `export.rs` (RGBA → ffmpeg), `main.rs` (CLI `--export`) |
| `am-cli` | `sample`, `ease`, `dump`, `media` — untuk memeriksa tanpa menonton video |

## Menambah satu efek (jalur yang sudah dipakai 124 kali)

1. `am-render/src/lib.rs`: tambah varian `EffectKind` + satu baris di `classify()`.
2. `am-render/src/lib.rs`: tambah varian `PixelEffect` (kalau ada parameter) dan
   bangunnya di `apply_*` — pola `ColorParams::new(a).with_b(b).with_color(..)`.
3. `am-render/src/color.rs`: tambah varian `ColorKind`, nomornya di `code()`,
   dan satu `case Nu:` di `switch u.kind`.
4. `am-studio/src/raster.rs`: di `pixel_effects()`, ubah `EffectKind` jadi
   `PixelEffect` dengan default dari katalog (`effect_params.py`).
5. Tulis tes. Render satu `Frame`, assert nilai piksel yang bermakna.

Kalau efeknya mengubah layer (bukan piksel), tempatnya `am-core/src/transform_effects.rs`
dan cukup daftarkan di `is_transform_effect()` + `apply()`.

## Jebakan yang sudah kena

- **WGSL**: tidak ada ternary `?:` (pakai `select()`), `target` itu reserved
  keyword, dan `wgpu` hanya bilang "parsing error" tanpa baris. Ada tes
  `the_effect_shader_parses` yang mem-parse WGSL pakai naga — jalankan itu dulu.
- **Strength nol harus identitas**. Dua kali salah: `pow(t, 1+s)` membuat nol jadi
  setelan paling ekstrem. Kurva yang benar `pow(t, s)` (rim tetap, nol = satu).
- **Frame dibaca premultiplied**. Alpha 0,5 pada merah penuh keluar `(128,0,0,128)`,
  bukan `(255,0,0,128)`.
- **`layer_norm` vs `v.uv`**: `v.uv` ruang seluruh tekstur, `layer_norm` ruang
  layer. Sampling harus `v.uv`; ukuran pola biasanya milik layer.
- **Ukuran kanvas** harus dikirim eksplisit (`pixels`), karena shader tidak tahu
  resolusi render.
- **Efek non-lokal** (stack) tidak boleh jalan di layer yang tidak terlihat —
  sudah ada guard `local.is_some() && !layer.hidden`.
- **`AM_SKIP_FX`** mematikan efek transform *dan* piksel; tanpa itu harness skor
  berbohong untuk `fade`/`shake2`.
- **`ColorParams` punya 4 slot warna**: `a`, `b`, `color` (w = toggle), `c`.
  Dulu warna kedua diselundupkan ke slot angka; jangan ulangi.

## Alat ukur (semua permanen, boleh dipakai)

```
python tools/effect_status.py     # berapa yang sudah, plus blend mode terpisah
python tools/effect_gaps.py       # daftar yang belum
python tools/effect_groups.py     # yang belum, dikelompokkan per keluarga
python tools/effect_params.py ID  # parameter + default dari katalog APK
python tools/effect_score.py      # korelasi tiap efek vs rekaman app (mahal)
python tools/ease_score.py        # bacaan easing mana yang paling cocok
```

`tools/_*.py` = skrip sekali pakai; di-`.gitignore`, jangan di-commit, hapus
setelah selesai.

## Verifikasi

```
cargo test                                    # 253 tes
cargo build --release
./target/release/am-studio.exe "C:/Users/USER/Downloads/#751.xml" \
  --export out.mp4 --fps 30 --long-side 480 --from 0 --to 2000
```

Bandingkan dengan `C:/Users/USER/Downloads/WhatsApp Video 2026-12-10 at 21.28.49.mp4`
(rekaman app, 911 frame). Korelasi terakhir pada preset ini **0,877**, mayoritas
frame tengah di atas 0,95.

## Yang sengaja belum / menyimpang

Belum dikerjakan (153 dari 277 efek):

| keluarga | jumlah | catatan |
|---|---|---|
| shape 3D (`cube`, `torus`, `heart`, `spherize`, `vr*`) | 23 | butuh proyeksi + pencahayaan; bukan satu `case` |
| noise/tekstur (`displacemap*`, `streaks*`, `fractalwarp*`, `lensflare`) | 28 | sebagian butuh tekstur map dari preset |
| `repeat.*` + `movealongpath` + `shaparts` | 10 | mengulang/menempatkan layer, bukan efek piksel |
| matte/mask (`mattechoke`, `feather`, `spill-cleanup`) | 11 | butuh mask path manual, belum ada sintaksnya |
| transisi (`pagecurl`, `glass`, `wipe`) | 9 | sebagian butuh comp/backdrop |
| hex (`hexarray`, `hextile`) | 4 | matematika sel hex |
| blur sisa (`lensblur`, `zoomblur3`, `chromatic*`) | 8 | |
| gradien/drawing (`gradientoverlay`, `contour`) | 9 | |
| sisa kecil (`brightcont`, `motionblur2/3`, `swirl3/4`, `glow` varian) | ~20 | kebanyakan alias + beda parameter |

Menyimpang dari app, disengaja dan dicatat di kode:

- `boxblur*` → gaussian yang sudah ada (beda di sudut kernel saja).
- Hue-disc dibaca sebagai RGB (`colortune`, `colorhot2`) — benar untuk roda netral,
  meleset untuk warna saturasi tinggi.
- `glow`, `shadow`, `longshadow`, `outline`, `spinblur`, `vortexblur` pakai tap
  diskrit (8–16 tap), bukan blur dua tahap. Untuk halo cukup; untuk blur besar
  hasilnya lebih "berbintik" daripada app.
- `starfield` `brightness` dibaca sebagai lebar falloff, bukan nilai.
- Audio (`<audio>`) dan `<bookmark>` sudah diparse, **belum dimix ke export**.
- `motionblur4` hanya kelompok posisi; skala/rotasi belum.
- `palette-map` palet custom 6..9 belum didukung.
- Font `Coolvetica Rg.ttf` tidak ikut package → fallback.

## Git

Repo ini milik user (`https://github.com/Greeezzz/Mota.git`), branch `master`.
Commit author wajib `Greeezzz <ychel4508@gmail.com>`:

```
git -c user.name=Greeezzz -c user.email=ychel4508@gmail.com commit -m "..."
```

Pesan commit menyebut angka tes dan jumlah efek yang benar — angka yang salah
pernah lolos dan harus diamandemen. Tidak ada PR: kerja langsung ke `master`.

## Langkah berikutnya yang paling murah dulu

1. Alias yang ketinggalan: `brightcont`, `brightcont2`, `swirl3/4`,
   `motionblur2/3`, `darkglow`, `edgeglow`, `inner-glow`, `lightglow`.
2. `gradientoverlay`, `contour`, `highlightshadow`.
3. `lensblur`, `zoomblur3` (blur dua tahap sudah ada di `blur.rs`).
4. `hexarray`/`hextile` (satu fungsi sel hex dipakai dua-duanya).
5. `repeat.*` — beda arsitektur, tapi ini yang paling berpengaruh ke preset.
6. Shape 3D — pekerjaan terpisah, jangan dicampur batch kecil.
