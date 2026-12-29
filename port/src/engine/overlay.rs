//! The race's overlay (the HUD in the 3D-card modes; Overlay.cpp, Hud_IniFiller.cpp,
//! Hud_Manager.cpp), laid out by overlay<car>.ini on a 640x480 screen:
//!
//!   [COMPOSITES]  groups (Speedometer, Communicator, ...); their Position is overwritten
//!                 when they slide in (FUN_0048ee50), so it isn't read here
//!   [ELEMENTS]    models: Anim = an animation in gen_anim.ini (e.g. the speedometer
//!                 body ovl5spd1.d3d with overlay.pcx), Position = x, y, z of the model's
//!                 origin, Scale; the model's y axis points up the screen, z into it
//!   [STRINGS]     texts: Position (of the letters' middle), RGBA (the font's colour is
//!                 multiplied by it), Scale, Alignment (left/center), Type (FIXED: every
//!                 character as wide as the font's widest), Length (the most characters),
//!                 Text (the default)
//!   [FONT1]       characters as rectangles of a texture: <name>=texture,x,y,w,h, where
//!                 <name> is the character, a word (SPACE, MINUS, SLASH, DIV) or, in
//!                 [FONT1_ASCII], a character code
//!
//! The overlay is seen in perspective (90 degrees, everything a unit in front of the eye)
//! with the depth test on: the glass lies behind the dials' frames (z 3 and 1), the texts
//! in front (0). A unit is 0.99 of a 640x480 pixel (FUN_0047fd20, FUN_0047cd90).
//!
//! The speedometer needle turns 160 degrees for 0..200 km/h (Ovl_Dashboard.cpp).

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::engine::mesh::Mesh;
use crate::engine::render::{Renderer, gl_rotate};
use crate::engine::texture::TextureManager;
use crate::game::track::{MeshCache, Track};
use crate::platform::gl::*;
use crate::res::archive::{equal_ci, find_file_ci, latin1_bytes};
use crate::xvga::inifile::{IniFile, atof, atoi, split_fields};

fn numbers(s: &str) -> Vec<f32> {
	let mut out = Vec::new();
	for f in split_fields(s, ',') {
		out.push(atof(&f) as f32);
	}
	out
}

#[derive(Clone, Default)]
struct Glyph {
	tex: u32,
	u0: f32,
	v0: f32,
	u1: f32,
	v1: f32,
	w: i32,
	h: i32,
}

#[derive(Clone)]
struct Element {
	x: f32,
	y: f32,
	z: f32,
	scale: f32,
	mesh: Option<Rc<Mesh>>,
	tex: u32,
	/// its animation's frames
	frames: Vec<(Option<Rc<Mesh>>, u32)>,
	tinted: bool,
	rgba: [f32; 4],
}

impl Default for Element {
	fn default() -> Self {
		Element {
			x: 0.0,
			y: 0.0,
			z: 0.0,
			scale: 1.0,
			mesh: None,
			tex: 0,
			frames: Vec::new(),
			tinted: false,
			rgba: [1.0, 1.0, 1.0, 1.0],
		}
	}
}

#[derive(Clone)]
struct Text {
	x: f32,
	y: f32,
	scale: f32,
	rgba: [f32; 4],
	centre: bool,
	fixed: bool,
	length: usize,
	text: String,
}

impl Default for Text {
	fn default() -> Self {
		Text {
			x: 0.0,
			y: 0.0,
			scale: 1.0,
			rgba: [1.0, 1.0, 1.0, 1.0],
			centre: false,
			fixed: false,
			length: usize::MAX,
			text: String::new(),
		}
	}
}

#[derive(Default)]
pub struct Overlay {
	glyphs: BTreeMap<i32, Glyph>,
	elements: BTreeMap<String, Element>,
	strings: BTreeMap<String, Text>,
	/// the widest character, for FIXED texts
	widest: i32,
}

/// How much of a pixel of 640x480 a unit is.
pub const UNIT: f32 = 0.99;

/// Where an overlay point lands on the 640x480 screen.
#[cfg(test)]
fn on_screen(p: [f32; 3]) -> [f32; 2] {
	let m = projection();
	let row = |i: usize| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i];
	let w = row(3);
	[(row(0) / w + 1.0) * 320.0, (1.0 - row(1) / w) * 240.0]
}

/// Overlay units (y down, z away) to clip space, column by column: the eye is 1 (320
/// pixels) in front of z 0, near and far at 0.5 and 2.
fn projection() -> [f32; 16] {
	const NEAR: f32 = 0.5;
	const FAR: f32 = 2.0;
	const K: f32 = UNIT / 320.0;
	const A: f32 = (FAR + NEAR) / (FAR - NEAR);
	const B: f32 = -2.0 * FAR * NEAR / (FAR - NEAR);
	[
		K,
		0.0,
		0.0,
		0.0, //
		0.0,
		-UNIT / 240.0,
		0.0,
		0.0, //
		0.0,
		0.0,
		A * K,
		K, //
		-1.0,
		1.0,
		A + B,
		1.0,
	]
}

impl Overlay {
	/// Reads overlay<car>.ini; the models come from the track's animations.
	pub fn load(
		&mut self,
		dir: &str,
		car: i32,
		track: &Track,
		meshes: &mut MeshCache,
		textures: &TextureManager,
	) -> bool {
		let mut ini = IniFile::default();
		// FUN_00487f20: any other car has car 5's.
		let mut path = find_file_ci(dir, &format!("overlay{}.ini", if (0..8).contains(&car) { car } else { 5 }));
		if path.is_empty() {
			path = find_file_ci(dir, "overlay0.ini");
		}
		if path.is_empty() || !ini.load(&path) {
			return false;
		}
		let origin = |sec: &str| -> (f32, f32, f32) {
			let p = numbers(&ini.get_or(sec, "Position", "0,0"));
			let at = |i: usize| p.get(i).copied().unwrap_or(0.0);
			(at(0), at(1), at(2))
		};
		let scale = |sec: &str| -> f32 {
			let sc = numbers(&ini.get_or(sec, "Scale", "1"));
			if sc.is_empty() || sc[0] <= 0.0 { 1.0 } else { sc[0] }
		};
		for k in ini.keys("ELEMENTS") {
			let name = ini.get("ELEMENTS", &k);
			let mut e = Element::default();
			(e.x, e.y, e.z) = origin(&name);
			e.scale = scale(&name);
			if ini.has(&name, "RGBA") {
				let c = numbers(&ini.get(&name, "RGBA"));
				for i in 0..4.min(c.len()) {
					e.rgba[i] = c[i] / 255.0;
				}
				e.tinted = true;
			}
			if let Some(f) = track.animation(&ini.get(&name, "Anim")) {
				if !f.is_empty() {
					e.mesh = meshes.get(&f[0].mesh);
					e.tex = textures.get(&f[0].texture);
				}
				for af in f {
					e.frames.push((meshes.get(&af.mesh), textures.get(&af.texture)));
				}
			}
			self.elements.insert(name, e);
		}
		for k in ini.keys("STRINGS") {
			let name = ini.get("STRINGS", &k);
			let mut t = Text::default();
			(t.x, t.y, _) = origin(&name);
			t.scale = scale(&name);
			let c = numbers(&ini.get_or(&name, "RGBA", "255,255,255,255"));
			for i in 0..4.min(c.len()) {
				t.rgba[i] = c[i] / 255.0;
			}
			t.centre = equal_ci(&ini.get(&name, "Alignment"), "center");
			t.fixed = equal_ci(&ini.get(&name, "Type"), "FIXED");
			t.length = ini.get_int(&name, "Length", i32::MAX).max(1) as usize;
			t.text = ini.get(&name, "Text");
			self.strings.insert(name, t);
		}
		// FONT1: characters, words and (in FONT1_ASCII) codes.
		const WORDS: [(&str, i32); 4] =
			[("SPACE", b' ' as i32), ("MINUS", b'-' as i32), ("SLASH", b'/' as i32), ("DIV", b':' as i32)];
		let glyphs = &mut self.glyphs;
		let mut glyph = |code: i32, value: &str| {
			let f = split_fields(value, ',');
			if f.len() < 5 {
				return;
			}
			let mut g = Glyph { tex: textures.get(&f[0]), ..Default::default() };
			let x = atoi(&f[1]);
			let y = atoi(&f[2]);
			g.w = atoi(&f[3]);
			g.h = atoi(&f[4]);
			// The overlay textures are 256x256.
			g.u0 = x as f32 / 256.0;
			g.v0 = y as f32 / 256.0;
			g.u1 = (x + g.w) as f32 / 256.0;
			g.v1 = (y + g.h) as f32 / 256.0;
			glyphs.insert(code, g);
		};
		for k in ini.keys("FONT1") {
			if let Some(w) = WORDS.iter().find(|w| w.0 == k) {
				glyph(w.1, &ini.get("FONT1", &k));
			} else if k.chars().count() == 1 {
				glyph(latin1_bytes(&k)[0] as i32, &ini.get("FONT1", &k));
			}
		}
		for k in ini.keys("FONT1_ASCII") {
			glyph(atoi(&k), &ini.get("FONT1_ASCII", &k));
		}
		self.widest = self.glyphs.values().map(|g| g.w).max().unwrap_or(0);
		!self.glyphs.is_empty()
	}

	/// Sets up the overlay's view; call before drawing.
	pub fn begin(&self) {
		glMatrixMode(GL_PROJECTION);
		glLoadMatrixf(projection().as_ptr());
		glMatrixMode(GL_MODELVIEW);
		glLoadIdentity();
		glDisable(GL_FOG);
		glDepthMask(GL_TRUE);
		glClear(GL_DEPTH_BUFFER_BIT);
		glEnable(GL_DEPTH_TEST);
		glDepthFunc(GL_LEQUAL);
	}

	/// A flat 640x480 view, for what covers the whole picture; begin() goes back.
	pub fn begin_flat(&self) {
		glMatrixMode(GL_PROJECTION);
		glLoadIdentity();
		glOrtho(0.0, 640.0, 480.0, 0.0, -100.0, 100.0);
		glMatrixMode(GL_MODELVIEW);
		glLoadIdentity();
		glDisable(GL_DEPTH_TEST);
		glDisable(GL_FOG);
	}

	pub fn has_element(&self, name: &str) -> bool {
		self.elements.contains_key(name)
	}

	/// Where an element (or a string) sits; None if there is none.
	pub fn origin(&self, name: &str) -> Option<(f32, f32)> {
		if let Some(e) = self.elements.get(name) {
			return Some((e.x, e.y));
		}
		if let Some(t) = self.strings.get(name) {
			return Some((t.x, t.y));
		}
		None
	}

	/// Draws an element, turned by angle degrees (clockwise) around its origin, scaled by
	/// zoom (the start digits grow in), and by stretch across (a bar filling up).
	pub fn element(&self, r: &Renderer, name: &str, angle: f32, zoom: f32, stretch: f32, frame: usize) {
		self.element_faded(r, name, angle, zoom, stretch, frame, 1.0);
	}

	/// Like element, with the whole element's alpha multiplied by `fade` (the start
	/// digits grow and fade out over their second).
	pub fn element_faded(
		&self,
		r: &Renderer,
		name: &str,
		angle: f32,
		zoom: f32,
		stretch: f32,
		frame: usize,
		fade: f32,
	) {
		let Some(e) = self.elements.get(name) else { return };
		let [red, green, blue, alpha] = e.rgba;
		let rgba = [red, green, blue, alpha * fade];
		self.draw(r, name, angle, zoom, stretch, frame, (e.tinted || fade != 1.0).then_some(&rgba));
	}

	/// Like element, in the colour rgba instead of its own (FUN_0047d1f0).
	#[allow(clippy::too_many_arguments)]
	pub fn element_coloured(
		&self,
		r: &Renderer,
		name: &str,
		angle: f32,
		zoom: f32,
		stretch: f32,
		frame: usize,
		rgba: &[f32; 4],
	) {
		self.draw(r, name, angle, zoom, stretch, frame, Some(rgba));
	}

	/// tint: a colour in place of the model's own.
	#[allow(clippy::too_many_arguments)]
	fn draw(
		&self,
		r: &Renderer,
		name: &str,
		angle: f32,
		zoom: f32,
		stretch: f32,
		frame: usize,
		tint: Option<&[f32; 4]>,
	) {
		let Some(e) = self.elements.get(name) else { return };
		let Some(mut mesh) = e.mesh.as_ref() else { return };
		let mut tex = e.tex;
		if frame > 0
			&& frame < e.frames.len()
			&& let Some(m) = e.frames[frame].0.as_ref()
		{
			mesh = m;
			tex = e.frames[frame].1;
		}
		glPushMatrix();
		glTranslatef(e.x, e.y, e.z);
		// The models' y axis points up the screen.
		let zoom = zoom * e.scale;
		glScalef(zoom * stretch, -zoom, zoom);
		if angle != 0.0 {
			gl_rotate(-angle, 0.0, 0.0, 1.0);
		}
		glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_MODULATE as GLint);
		// The dashboard is see-through (its vertices' alpha), the glass behind it more so; the
		// lamps' glows are alpha maps (black where clear), added on.
		glEnable(GL_BLEND);
		glEnable(GL_CULL_FACE);
		glFrontFace(GL_CW);
		let glow = name.ends_with("_GLOW");
		if glow {
			glDepthMask(GL_FALSE);
			glBlendFunc(GL_ONE, GL_ONE);
		} else {
			glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
		}
		r.draw_mesh_blended(mesh, tex, tint);
		glDepthMask(GL_TRUE);
		glDisable(GL_CULL_FACE);
		glDisable(GL_BLEND);
		glPopMatrix();
	}

	/// How far a character moves the pen, scale 1. The letters are drawn at UNIT, but
	/// spaced in whole pixels (0x487220).
	fn advance(&self, c: u8, fixed: bool) -> f32 {
		let w = if fixed { self.widest } else { self.glyph(c).map_or(0, |g| g.w) };
		w as f32 / UNIT
	}

	/// Capitals stand in for the letters the font lacks (FUN_0047ea10).
	fn glyph(&self, c: u8) -> Option<&Glyph> {
		self.glyphs.get(&(c as i32)).or_else(|| self.glyphs.get(&(c.to_ascii_uppercase() as i32)))
	}

	/// The pen's start for a text at x (FUN_004869e0, FUN_00486ad0). A FIXED text is
	/// centred by whole characters within its length (FUN_0047d740).
	fn start(&self, x: f32, bytes: &[u8], scale: f32, centre: bool, fixed: bool, length: usize) -> f32 {
		if !centre {
			return x;
		}
		if fixed && length != usize::MAX {
			let pad = (length - bytes.len()) / 2;
			return x + (pad as f32 - length as f32 / 2.0) * self.advance(b' ', true) * scale;
		}
		x - bytes.iter().map(|&c| self.advance(c, fixed)).sum::<f32>() * scale / 2.0
	}

	/// Draws a text; y is the letters' middle.
	#[allow(clippy::too_many_arguments)]
	pub fn text(&self, x: f32, y: f32, s: &str, scale: f32, rgba: &[f32; 4], centre: bool, fixed: bool, length: usize) {
		let mut bytes = latin1_bytes(s);
		bytes.truncate(length);
		let mut x = self.start(x, &bytes, scale, centre, fixed, length);
		glEnable(GL_TEXTURE_2D);
		glEnable(GL_ALPHA_TEST);
		glAlphaFunc(GL_GREATER, 0.5 * rgba[3]);
		if rgba[3] < 1.0 {
			glEnable(GL_BLEND);
			glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
		}
		glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_MODULATE as GLint);
		glColor4f(rgba[0], rgba[1], rgba[2], rgba[3]);
		for &c in &bytes {
			let advance = self.advance(c, fixed) * scale;
			if let Some(g) = self.glyph(c)
				&& g.tex != 0
			{
				let (w, h) = (g.w as f32 * scale, g.h as f32 * scale);
				let (left, top) = (x + (advance - w) / 2.0, y - h / 2.0);
				glBindTexture(GL_TEXTURE_2D, g.tex);
				glBegin(GL_QUADS);
				glTexCoord2f(g.u0, g.v0);
				glVertex2f(left, top);
				glTexCoord2f(g.u1, g.v0);
				glVertex2f(left + w, top);
				glTexCoord2f(g.u1, g.v1);
				glVertex2f(left + w, top + h);
				glTexCoord2f(g.u0, g.v1);
				glVertex2f(left, top + h);
				glEnd();
			}
			x += advance;
		}
		glDisable(GL_ALPHA_TEST);
		glDisable(GL_BLEND);
		glColor4f(1.0, 1.0, 1.0, 1.0);
	}

	/// Draws a string element with the given text (empty: its default text).
	pub fn string(&self, name: &str, s: &str) {
		self.string_faded(name, s, 1.0);
	}

	/// ... with its alpha multiplied by `fade`.
	pub fn string_faded(&self, name: &str, s: &str, fade: f32) {
		let Some(t) = self.strings.get(name) else { return };
		let rgba = [t.rgba[0], t.rgba[1], t.rgba[2], t.rgba[3] * fade];
		self.text(t.x, t.y, if s.is_empty() { &t.text } else { s }, t.scale, &rgba, t.centre, t.fixed, t.length);
	}

	/// ... moved to x, y.
	pub fn string_at(&self, name: &str, x: f32, y: f32, s: &str) {
		let Some(t) = self.strings.get(name) else { return };
		self.text(x, y, if s.is_empty() { &t.text } else { s }, t.scale, &t.rgba, t.centre, t.fixed, t.length);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn close(a: [f32; 2], b: [f32; 2]) -> bool {
		(a[0] - b[0]).abs() < 0.1 && (a[1] - b[1]).abs() < 0.1
	}

	/// Measured in a recording of the original, 640x480.
	#[test]
	fn the_overlay_lies_where_the_original_has_it() {
		assert!(close(on_screen([640.0, 480.0, 0.0]), [633.6, 475.2]));
		// The portraits, ten units back, move toward the middle.
		assert!(close(on_screen([25.0, 25.0, 10.0]), [33.6, 31.2]));
	}

	#[test]
	fn a_fixed_text_is_centred_by_whole_characters() {
		let o = Overlay { widest: 20, ..Default::default() };
		// STRING_COUNTDOWN_TIMER: seven of ten characters at 335, scale 1.5.
		let x = o.start(335.0, b"00:28:9", 1.5, true, true, 10);
		assert!((x * UNIT - 211.65).abs() < 0.1, "{x}");
		assert!((o.advance(b':', true) * 1.5 * UNIT - 30.0).abs() < 1e-3);
	}
}
