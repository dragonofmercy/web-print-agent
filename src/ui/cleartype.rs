//! ClearType for egui: a plugin that hides the glyphs egui paints and draws them again from DirectWrite's own.
//!
//! egui still lays the text out, and paints its backgrounds, selections and underlines. A text this cannot draw alike (a glyph
//! the font lacks, an emoji, a ligature, a rotation) is left to egui as a whole.

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui_glow::CallbackFn;
use eframe::glow::{self, HasContext};
use egui::epaint::{PaintCallback, TextShape};
use egui::{Color32, Context, FontDefinitions, FontFamily, FullOutput, Plugin, Shape};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::WindowsAndMessaging::{FE_FONTSMOOTHINGCLEARTYPE, SPI_GETFONTSMOOTHING, SPI_GETFONTSMOOTHINGTYPE, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
use windows::core::PCWSTR;

/// Positions of a glyph inside a pixel.
const STEPS: f32 = 4.0;
/// shortcut: one texture and no eviction, text goes back to egui once it is full; evict if a page ever shows that many glyphs.
const ATLAS: u32 = 1024;
const VERTEX: usize = 20;

/// Turns ClearType on for `ctx`. Does nothing when Windows has it off or when OpenGL is too old: egui's own text stays.
pub fn install(ctx: &Context, gl: Option<&Arc<glow::Context>>, fonts: &FontDefinitions) {
    if std::env::var_os("PRINTAGENT_CLEARTYPE").is_some_and(|value| value == "0") || !enabled_in_windows() {
        tracing::info!("ClearType is off");
        return;
    }
    let Some(gl) = gl else { return };
    match Glyphs::new(fonts).map_err(|e| e.to_string()).and_then(|glyphs| Ok((Gpu::new(gl, &glyphs)?, glyphs))) {
        Ok((gpu, glyphs)) => {
            tracing::info!("ClearType is on, {} font families", glyphs.faces.len());
            ctx.add_plugin(ClearType { glyphs, gpu: Arc::new(gpu) });
        }
        Err(e) => tracing::warn!("No ClearType: {e}"),
    }
}

fn enabled_in_windows() -> bool {
    let read = |action: SYSTEM_PARAMETERS_INFO_ACTION| {
        let mut value = 0u32;
        // SAFETY: both actions write one 32-bit value.
        unsafe { SystemParametersInfoW(action, 0, Some((&raw mut value).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.map(|()| value).unwrap_or_default()
    };
    read(SPI_GETFONTSMOOTHING) != 0 && read(SPI_GETFONTSMOOTHINGTYPE) == FE_FONTSMOOTHINGCLEARTYPE
}

struct ClearType {
    glyphs: Glyphs,
    gpu: Arc<Gpu>,
}

impl Plugin for ClearType {
    fn debug_name(&self) -> &'static str {
        "cleartype"
    }

    fn output_hook(&mut self, _: &Context, output: &mut FullOutput) {
        let scale = output.pixels_per_point;
        for clipped in &mut output.shapes {
            if clipped.transform_after_tessellation == egui::emath::TSTransform::IDENTITY {
                self.replace(&mut clipped.shape, scale);
            }
        }
    }
}

impl ClearType {
    fn replace(&mut self, shape: &mut Shape, scale: f32) {
        match shape {
            Shape::Vec(shapes) => shapes.iter_mut().for_each(|shape| self.replace(shape, scale)),
            Shape::Text(text) => {
                let Some(vertices) = self.glyphs.vertices(text, scale) else { return };
                if vertices.is_empty() {
                    return;
                }
                let uploads = std::mem::take(&mut self.glyphs.uploads);
                self.gpu.uploads.lock().unwrap_or_else(PoisonError::into_inner).extend(uploads);
                let gpu = self.gpu.clone();
                let callback = PaintCallback {
                    rect: text.visual_bounding_rect().expand(2.0),
                    callback: Arc::new(CallbackFn::new(move |info, painter| gpu.paint(painter.gl(), info.screen_size_px, &vertices))),
                };
                let mut hidden = text.clone();
                hidden.override_text_color = Some(Color32::TRANSPARENT);
                *shape = Shape::Vec(vec![Shape::Text(hidden), Shape::Callback(callback)]);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: usize,
    glyph: u16,
    size: u32,
    step: u8,
}

/// A glyph in the atlas, in pixels. `left` and `top` are from its origin on the baseline.
#[derive(Clone, Copy, Default)]
struct Sprite {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    x: u32,
    y: u32,
}

struct Upload {
    sprite: Sprite,
    rgba: Vec<u8>,
}

/// The glyphs drawn by DirectWrite, and where they are in the atlas.
struct Glyphs {
    factory: IDWriteFactory,
    params: IDWriteRenderingParams,
    bgr: bool,
    faces: HashMap<FontFamily, (usize, IDWriteFontFace)>,
    sprites: HashMap<Key, Option<Sprite>>,
    shelves: Shelves,
    uploads: Vec<Upload>,
}

impl Glyphs {
    fn new(fonts: &FontDefinitions) -> windows::core::Result<Self> {
        // SAFETY: plain COM calls, with paths that live through them.
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let params = factory.CreateRenderingParams()?;
            let folder = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_default()).join("Fonts");
            let mut faces = HashMap::new();
            for (family, names) in &fonts.families {
                // Fonts are registered under their file name; egui's own have none, and stay with egui.
                let Some(path) = names.first().map(|name| folder.join(name)).filter(|path| path.is_file()) else { continue };
                let face = open(&factory, &path)?;
                faces.insert(family.clone(), (faces.len(), face));
            }
            Ok(Self {
                bgr: params.GetPixelGeometry() == DWRITE_PIXEL_GEOMETRY_BGR,
                factory,
                params,
                faces,
                sprites: HashMap::new(),
                shelves: Shelves::default(),
                uploads: Vec::new(),
            })
        }
    }

    /// Two triangles per glyph, in physical pixels. `None` when egui must draw this text itself.
    fn vertices(&mut self, text: &TextShape, scale: f32) -> Option<Vec<u8>> {
        let galley = &text.galley;
        if text.angle != 0.0 || galley.pixels_per_point != scale || text.opacity_factor <= 0.0 {
            return None;
        }
        // As the tessellator does.
        let origin = (text.pos.to_vec2() * scale).round();
        let mut out = Vec::new();
        let mut offset = 0;
        for row in &galley.rows {
            let row_origin = origin + row.pos.to_vec2() * scale;
            let mut cursor = 0.0;
            for glyph in &row.glyphs {
                let section = galley.job.sections.iter().rev().find(|section| section.byte_range.start.0 <= offset)?;
                offset += glyph.chr.len_utf8();
                // egui keeps whole pixels only: the advances give the fraction back, until something else moved the glyph.
                let snapped = glyph.pos.x * scale;
                if (cursor - snapped).abs() > 0.51 {
                    cursor = snapped;
                }
                let x = row_origin.x + cursor;
                cursor += glyph.advance_width * scale;
                if glyph.uv_rect.is_nothing() {
                    // Empty, unless its letter was drawn by the glyph before (ligature, accent).
                    if glyph.chr.is_whitespace() {
                        continue;
                    }
                    return None;
                }
                if glyph.is_color || section.format.italics {
                    return None;
                }
                let own = row.visuals.mesh.vertices.get(glyph.first_vertex as usize)?.color;
                let mut color = text.override_text_color.unwrap_or(if own == Color32::PLACEHOLDER { text.fallback_color } else { own });
                if text.opacity_factor < 1.0 {
                    color = color.gamma_multiply(text.opacity_factor);
                }
                let steps = (x * STEPS).round();
                let left = (steps / STEPS).floor();
                let step = (steps - left * STEPS) as u8;
                let font = &section.format.font_id;
                let sprite = self.sprite(&font.family, glyph.chr, font.size * scale, step)?;
                if sprite.width > 0 {
                    let top = (row_origin.y + glyph.pos.y * scale).round() + sprite.top as f32;
                    quad(&mut out, left + sprite.left as f32, top, sprite, color);
                }
            }
            offset += usize::from(row.ends_with_newline);
        }
        Some(out)
    }

    /// `None` when the font has no such glyph, or when the atlas is full.
    fn sprite(&mut self, family: &FontFamily, chr: char, size: f32, step: u8) -> Option<Sprite> {
        let (index, face) = self.faces.get(family)?;
        let mut glyph = 0;
        // SAFETY: one code point in, one index out.
        unsafe { face.GetGlyphIndices(&u32::from(chr), 1, &mut glyph) }.ok()?;
        if glyph == 0 {
            return None;
        }
        let key = Key { face: *index, glyph, size: size.to_bits(), step };
        if let Some(known) = self.sprites.get(&key) {
            return *known;
        }
        let sprite = self.draw(face, glyph, size, f32::from(step) / STEPS).inspect_err(|e| tracing::warn!("Glyph {chr:?} not drawn: {e}")).ok().and_then(|(mut sprite, rgba)| {
            if sprite.width > 0 {
                (sprite.x, sprite.y) = self.shelves.place(sprite.width, sprite.height)?;
                self.uploads.push(Upload { sprite, rgba });
            }
            Some(sprite)
        });
        self.sprites.insert(key, sprite);
        sprite
    }

    fn draw(&self, face: &IDWriteFontFace, glyph: u16, size: f32, x: f32) -> windows::core::Result<(Sprite, Vec<u8>)> {
        let mut run = DWRITE_GLYPH_RUN {
            fontFace: std::mem::ManuallyDrop::new(Some(face.clone())),
            fontEmSize: size,
            glyphCount: 1,
            glyphIndices: &glyph,
            ..Default::default()
        };
        // SAFETY: `run` and the glyph it points to outlive the calls, and the buffer has the size of the bounds.
        let analysis = unsafe {
            let mode = match face.GetRecommendedRenderingMode(size, 1.0, DWRITE_MEASURING_MODE_NATURAL, &self.params) {
                Ok(mode @ (DWRITE_RENDERING_MODE_NATURAL | DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)) => mode,
                _ => DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
            };
            let analysis = self.factory.CreateGlyphRunAnalysis(&run, 1.0, None, mode, DWRITE_MEASURING_MODE_NATURAL, x, 0.0);
            std::mem::ManuallyDrop::drop(&mut run.fontFace);
            analysis?
        };
        // SAFETY: as above.
        unsafe {
            let bounds = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)?;
            let (width, height) = ((bounds.right - bounds.left).max(0) as u32, (bounds.bottom - bounds.top).max(0) as u32);
            let mut rgb = vec![0; (width * height * 3) as usize];
            if !rgb.is_empty() {
                analysis.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &bounds, &mut rgb)?;
            }
            let rgba = rgb.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| if self.bgr { [b, g, r, 255] } else { [r, g, b, 255] }).collect();
            let sprite = Sprite {
                left: bounds.left,
                top: bounds.top,
                width,
                height,
                ..Default::default()
            };
            Ok((sprite, rgba))
        }
    }
}

/// SAFETY: a plain COM call; `unsafe` only for the bindings.
unsafe fn open(factory: &IDWriteFactory, path: &Path) -> windows::core::Result<IDWriteFontFace> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let file = factory.CreateFontFileReference(PCWSTR(path.as_ptr()), None)?;
        factory.CreateFontFace(DWRITE_FONT_FACE_TYPE_TRUETYPE, &[Some(file)], 0, DWRITE_FONT_SIMULATIONS_NONE)
    }
}

fn quad(out: &mut Vec<u8>, left: f32, top: f32, sprite: Sprite, color: Color32) {
    let (width, height) = (sprite.width as f32, sprite.height as f32);
    for (x, y) in [(0.0, 0.0), (width, 0.0), (0.0, height), (0.0, height), (width, 0.0), (width, height)] {
        for value in [left + x, top + y, sprite.x as f32 + x, sprite.y as f32 + y] {
            out.extend(value.to_ne_bytes());
        }
        out.extend(color.to_array());
    }
}

/// Rows of glyphs, filled from left to right.
#[derive(Default)]
struct Shelves {
    x: u32,
    y: u32,
    height: u32,
}

impl Shelves {
    fn place(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if self.x + width > ATLAS {
            (self.x, self.y, self.height) = (0, self.y + self.height, 0);
        }
        if width > ATLAS || self.y + height > ATLAS {
            return None;
        }
        let place = (self.x, self.y);
        self.x += width;
        self.height = self.height.max(height);
        Some(place)
    }
}

/// The OpenGL side. Its objects go with the context, when the window closes.
struct Gpu {
    program: glow::Program,
    screen: Option<glow::UniformLocation>,
    array: glow::VertexArray,
    buffer: glow::Buffer,
    texture: glow::Texture,
    uploads: Mutex<Vec<Upload>>,
}

const VERTEX_SHADER: &str = "#version 330
uniform vec2 screen;
layout(location = 0) in vec2 position;
layout(location = 1) in vec2 texel;
layout(location = 2) in vec4 color;
out vec2 v_texel;
flat out vec4 v_color;
void main() {
    gl_Position = vec4(2.0 * position.x / screen.x - 1.0, 1.0 - 2.0 * position.y / screen.y, 0.0, 1.0);
    v_texel = texel;
    v_color = color;
}";

// The second output is the coverage of each of the three subpixels. Contrast and gamma are DirectWrite's own correction, as
// published in Windows Terminal (MIT).
const FRAGMENT_SHADER: &str = "#version 330
uniform sampler2D atlas;
uniform vec4 gamma;
uniform float contrast;
in vec2 v_texel;
flat in vec4 v_color;
layout(location = 0, index = 0) out vec4 ink;
layout(location = 0, index = 1) out vec4 coverage;
void main() {
    vec3 color = v_color.a > 0.0 ? v_color.rgb / v_color.a : vec3(0.0);
    float k = contrast * clamp(4.0 * (0.75 - dot(color, vec3(0.30, 0.59, 0.11))), 0.0, 1.0);
    vec3 a = texelFetch(atlas, ivec2(v_texel), 0).rgb;
    a = a * (k + 1.0) / (a * k + 1.0);
    a += a * (1.0 - a) * ((gamma.x * color + gamma.y) * a + (gamma.z * color + gamma.w));
    ink = vec4(v_color.rgb * a, 0.0);
    coverage = vec4(v_color.a * a, 0.0);
}";

impl Gpu {
    fn new(gl: &glow::Context, glyphs: &Glyphs) -> Result<Self, String> {
        let version = gl.version();
        if version.is_embedded || (version.major, version.minor) < (3, 3) {
            return Err(format!("OpenGL {}.{}", version.major, version.minor));
        }
        // SAFETY: the context is current while eframe creates the app, and every pointer is an offset in the bound buffer.
        unsafe {
            let program = gl.create_program()?;
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX_SHADER), (glow::FRAGMENT_SHADER, FRAGMENT_SHADER)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            gl.use_program(Some(program));
            gl.uniform_1_i32(gl.get_uniform_location(program, "atlas").as_ref(), 0);
            gl.uniform_4_f32_slice(gl.get_uniform_location(program, "gamma").as_ref(), &gamma_ratios(glyphs.params.GetGamma()));
            gl.uniform_1_f32(gl.get_uniform_location(program, "contrast").as_ref(), glyphs.params.GetEnhancedContrast());
            gl.use_program(None);

            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            // No mipmaps, or the texture is incomplete.
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, ATLAS as i32, ATLAS as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            gl.bind_texture(glow::TEXTURE_2D, None);

            let array = gl.create_vertex_array()?;
            let buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(array));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for (index, size, kind, offset) in [(0, 2, glow::FLOAT, 0), (1, 2, glow::FLOAT, 8), (2, 4, glow::UNSIGNED_BYTE, 16)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, kind, kind == glow::UNSIGNED_BYTE, VERTEX as i32, offset);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            Ok(Self {
                screen: gl.get_uniform_location(program, "screen"),
                program,
                array,
                buffer,
                texture,
                uploads: Mutex::default(),
            })
        }
    }

    /// egui sets its own state again afterwards, and has already set the clip rectangle.
    fn paint(&self, gl: &glow::Context, [width, height]: [u32; 2], vertices: &[u8]) {
        // SAFETY: called by egui's painter with the context current; the slices have the sizes given.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            for Upload { sprite, rgba } in self.uploads.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
                let (x, y, width, height) = (sprite.x as i32, sprite.y as i32, sprite.width as i32, sprite.height as i32);
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, x, y, width, height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&rgba)));
            }
            gl.viewport(0, 0, width as i32, height as i32);
            gl.use_program(Some(self.program));
            gl.uniform_2_f32(self.screen.as_ref(), width as f32, height as f32);
            // Each subpixel is mixed by its own coverage. The window stays opaque.
            gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC1_COLOR, glow::ZERO, glow::ONE);
            gl.bind_vertex_array(Some(self.array));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, vertices, glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLES, 0, (vertices.len() / VERTEX) as i32);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
    }
}

/// DirectWrite's table for gamma 1.0 to 2.2, as published in Windows Terminal (MIT).
fn gamma_ratios(gamma: f32) -> [f32; 4] {
    const RATIOS: [[f32; 4]; 13] = [
        [0.0, 0.0, 0.0, 0.0],
        [0.0166, -0.0807, 0.2227, -0.0751],
        [0.0350, -0.1760, 0.4325, -0.1370],
        [0.0543, -0.2821, 0.6302, -0.1876],
        [0.0739, -0.3963, 0.8167, -0.2287],
        [0.0933, -0.5161, 0.9926, -0.2616],
        [0.1121, -0.6395, 1.1588, -0.2877],
        [0.1300, -0.7649, 1.3159, -0.3080],
        [0.1469, -0.8911, 1.4644, -0.3234],
        [0.1627, -1.0170, 1.6051, -0.3347],
        [0.1773, -1.1420, 1.7385, -0.3426],
        [0.1908, -1.2652, 1.8650, -0.3476],
        [0.2031, -1.3864, 1.9851, -0.3501],
    ];
    let [x, y, z, w] = RATIOS[((gamma * 10.0).round() as usize).clamp(10, 22) - 10];
    let (even, odd) = (65536.0 / 65025.0, 256.0 / 255.0);
    [x * even, y * odd, z * even, w * odd]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::panel::fonts;

    /// The text of a label at 100%, as egui hands it to the painter.
    fn text(content: &str) -> TextShape {
        let ctx = Context::default();
        ctx.set_fonts(fonts().clone());
        let mut found = None;
        for _ in 0..2 {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.label(content);
            });
            // egui panics on textures dropped without being painted.
            output.textures_delta.clear();
            found = output.shapes.into_iter().find_map(|clipped| match clipped.shape {
                Shape::Text(text) => Some(text),
                _ => None,
            });
        }
        found.unwrap()
    }

    fn glyphs() -> Glyphs {
        Glyphs::new(fonts()).unwrap()
    }

    #[test]
    fn every_letter_is_drawn_with_its_own_subpixels() {
        let mut glyphs = glyphs();
        let vertices = glyphs.vertices(&text("Réglages du poste"), 1.0).unwrap();
        // Two triangles for each of the 15 letters, none for the two spaces.
        assert_eq!(vertices.len(), 15 * 6 * VERTEX);
        assert!(glyphs.uploads.iter().any(|upload| upload.rgba.chunks(4).any(|p| p[0] != p[2])));
    }

    #[test]
    fn known_glyphs_are_not_drawn_again() {
        let mut glyphs = glyphs();
        glyphs.vertices(&text("Imprimantes"), 1.0).unwrap();
        glyphs.uploads.clear();
        glyphs.vertices(&text("Imprimantes"), 1.0).unwrap();
        assert!(glyphs.uploads.is_empty());
    }

    #[test]
    fn what_the_font_lacks_is_left_to_egui() {
        assert!(glyphs().vertices(&text("Poste \u{1F5A8}"), 1.0).is_none());
        let mut rotated = text("Poste");
        rotated.angle = 0.5;
        assert!(glyphs().vertices(&rotated, 1.0).is_none());
    }

    #[test]
    fn shelves_never_overlap_and_end() {
        let mut shelves = Shelves::default();
        assert_eq!(shelves.place(ATLAS - 10, 20), Some((0, 0)));
        assert_eq!(shelves.place(10, 5), Some((ATLAS - 10, 0)));
        assert_eq!(shelves.place(10, 5), Some((0, 20)));
        assert_eq!(shelves.place(10, ATLAS), None);
        assert_eq!(shelves.place(ATLAS + 1, 1), None);
    }
}
