//! The race (spel.dat): a stage, the player's car and the field, traffic and police.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Write;
use std::rc::Rc;

use crate::audio::race_sound::RaceSound;
use crate::engine::collision::CollisionWorld;
use crate::engine::mesh::Mesh;
use crate::engine::overlay::{Overlay, UNIT};
use crate::engine::render::{Renderer, gl_look_at_up, gl_mult_world, gl_perspective, gl_rotate};
use crate::engine::texture::TextureManager;
use crate::game::ai_driver::{
	AiCar, AiDriver, CatchUp, Hunt, LaneDir, Opponent, SteerLaw, SupercopLaw, angle_to, chunk_diff, place_mode,
	traffic_flag, traffic_zone_speed,
};
use crate::game::car::{self, Car, CarInput, CarSpec, Suspension, UNITS};
use crate::game::language::*;
use crate::game::loose_objects::LooseObjects;
use crate::game::paths::{Path, load_paths};
use crate::game::police::{CopAction, CopPlan, PoliceRules, zone_at};
use crate::game::race_rules::RaceRules;
use crate::game::track::{AnimFrame, DriveNode, MeshCache, Track};
use crate::platform::gl::*;
use crate::platform::sys::*;
use crate::race::camera;
use crate::race::communicator::{Communicator, SLIDE_IN, ease, supercop_near};
use crate::race::effects::Effects;
use crate::res::archive::{NamedArchive, equal_ci, find_file_ci};
use crate::xvga::inifile::{IniFile, atof, atoi, split_fields};

#[derive(Clone, Debug)]
pub struct RaceOptions {
	pub stage: i32,
	pub league: i32,
	/// entry in CAR_CFG.INI [league<n>]
	pub car: i32,
	/// the garage's upgrades (0 or 1)
	pub motor: i32,
	pub gearbox: i32,
	pub tyres: i32,
	pub abs: i32,
	/// 0 easy, 1 normal, 2 hard; -1: game.ini [OPTIONS] Difficulty
	pub difficulty: i32,
	/// 0: game.ini [OPTIONS] Nrlaps
	pub laps: i32,
	/// A chase's clock (Gm_ini.cpp: timer 11): game.ini [PLAYER] checkpoint_value times
	/// CHECKPOINT_SPEED ms (the menu's static.ini [CHECKPOINTTIME] for the difficulty), and
	/// as much again at each TIME_CHECK on the road. 0: no clock.
	pub checkpoint_speed: i32,
	/// The player's settings (the menu writes them to game.ini and Raser.ini in the
	/// original): keys up, down, left, right as virtual-key codes (0: game.ini's), and
	/// the music and effects volumes 0..1 (negative: Raser.ini's).
	/// ... and the turbo (EXTRA1), handbrake (EXTRA2), horn (EXTRA3)
	pub keys: [i32; 7],
	/// The controller (the menu's CONTROLTYPE: 0 keyboard, 1 joystick, 2 joypad, 3 wheel)
	/// and its sensitivity (0..100; -1: game.ini [INPUT] SENSITIVITY).
	pub device: i32,
	pub sensitivity: i32,
	/// The track's lap record (s; 0: none), for the race's NIEUW RONDE RECORD.
	pub record_lap: f32,
	pub music_volume: f32,
	pub sfx_volume: f32,
	pub police_volume: f32,
	/// The tune of the race before (Raser.ini [MUSIC]); -1: as Raser.ini has it.
	pub last_tune: i32,
	/// game.ini [PLAYER] MONEY and TURBO_AMOUNT (0..100): what the player brings.
	pub money: i32,
	/// seconds; a chase must be finished in time (0: none)
	pub turbo: f32,
	/// Testing: drive by itself along the drive map (also with A2_AUTOPILOT=1).
	pub autopilot: bool,
	/// The menu's OPPONENTS inis flag: chases have no rival racers.
	pub opponents: bool,
}

impl Default for RaceOptions {
	fn default() -> Self {
		RaceOptions {
			stage: 0,
			league: 0,
			car: 0,
			motor: 0,
			gearbox: 0,
			tyres: 0,
			abs: 0,
			difficulty: -1,
			laps: 0,
			checkpoint_speed: 0,
			keys: [0; 7],
			device: 0,
			sensitivity: -1,
			record_lap: 0.0,
			music_volume: -1.0,
			sfx_volume: -1.0,
			police_volume: -1.0,
			last_tune: -1,
			money: 0,
			turbo: 0.0,
			autopilot: false,
			opponents: true,
		}
	}
}

#[derive(Clone, Debug, Default)]
pub struct RaceResultEntry {
	/// CAR_CFG.INI racer, also the character's number
	pub car: i32,
	/// seconds
	pub time: f32,
	pub player: bool,
}

/// How the race went, for the menu: the field in finishing order. Racers still on the road
/// when the player finished get a time from their pace so far.
#[derive(Clone, Debug, Default)]
pub struct RaceResult {
	pub finished: bool,
	pub time_up: bool,
	pub total_loss: bool,
	pub quit: bool,
	pub order: Vec<RaceResultEntry>,
	pub lap_times: Vec<f32>,
	/// the player's, 1..
	pub position: i32,
	/// after pick-ups and fines
	pub money: i32,
	/// what is left in the tank
	pub turbo: f32,
	/// the tune played, for the next race's last_tune
	pub tune: Option<i32>,
}

const PI: f32 = 3.14159265;
// The physics runs at a fixed rate, whatever the frame rate.
const STEP: f32 = 1.0 / 66.0;

fn lower(s: &str) -> String {
	s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// printf with one int argument, for the language file's formats (e.g. "POSITIE: %d").
fn format_int(fmt: &str, v: i32) -> String {
	let c: Vec<char> = fmt.chars().collect();
	let mut out = String::new();
	let mut used = false;
	let mut i = 0;
	while i < c.len() {
		if c[i] != '%' {
			out.push(c[i]);
			i += 1;
			continue;
		}
		let mut j = i + 1;
		if j < c.len() && c[j] == '%' {
			out.push('%');
			i = j + 1;
			continue;
		}
		let zero = j < c.len() && c[j] == '0';
		if zero {
			j += 1;
		}
		let mut width = 0usize;
		while j < c.len() && c[j].is_ascii_digit() {
			width = width * 10 + c[j] as usize - '0' as usize;
			j += 1;
		}
		if j < c.len() && (c[j] == 'd' || c[j] == 'i') && !used {
			used = true;
			out.push_str(&if zero {
				format!("{:0width$}", v, width = width)
			} else {
				format!("{:width$}", v, width = width)
			});
			i = j + 1;
			continue;
		}
		out.push(c[i]);
		i += 1;
	}
	out
}

/// The keys from game.ini [INPUT] (Windows virtual-key codes).
struct Keys {
	left: i32,
	right: i32,
	up: i32,
	down: i32,
	turbo: i32,
	handbrake: i32,
	horn: i32,
	sensitivity: i32,
}

impl Default for Keys {
	fn default() -> Self {
		Keys { left: 37, right: 39, up: 38, down: 40, turbo: 17, handbrake: 18, horn: 72, sensitivity: 50 }
	}
}

impl Keys {
	fn load(&mut self, dir: &str) {
		let mut ini = IniFile::default();
		let path = find_file_ci(dir, "game.ini");
		if path.is_empty() || !ini.load(&path) {
			return;
		}
		self.left = ini.get_int("INPUT", "LEFT", self.left);
		self.right = ini.get_int("INPUT", "RIGHT", self.right);
		self.up = ini.get_int("INPUT", "UP", self.up);
		self.down = ini.get_int("INPUT", "DOWN", self.down);
		self.turbo = ini.get_int("INPUT", "EXTRA1", self.turbo);
		self.handbrake = ini.get_int("INPUT", "EXTRA2", self.handbrake);
		self.horn = ini.get_int("INPUT", "EXTRA3", self.horn);
		self.sensitivity = ini.get_int("INPUT", "SENSITIVITY", self.sensitivity);
	}
}

#[derive(Clone, Default)]
struct CarModel {
	body: Option<Rc<Mesh>>,
	wheel: Option<Rc<Mesh>>,
	windows: Option<Rc<Mesh>>,
	body_tex: u32,
	wheel_tex: u32,
	windows_tex: u32,
	/// All the animation's frames: 5 on are the damage phases' bodies.
	frames: Vec<(Option<Rc<Mesh>>, u32)>,
}

impl CarModel {
	/// The heights its front, rear, left and right are touched at.
	fn bumpers(&self) -> Option<[f32; 4]> {
		let points = &self.body.as_ref()?.vertices;
		Some([[0.0, 1.0], [0.0, -1.0], [-1.0, 0.0], [1.0, 0.0]].map(|d| {
			let out = |v: &crate::engine::mesh::MeshVertex| v.x * d[0] + v.z * d[1];
			let far = points.iter().map(out).fold(f32::MIN, f32::max);
			let ys = points.iter().filter(|v| out(v) > far - 0.3).map(|v| v.y);
			let (lo, hi) = ys.fold((f32::MAX, f32::MIN), |(lo, hi), y| (lo.min(y), hi.max(y)));
			(lo + hi) / 2.0
		}))
	}

	/// The body's farthest points every way: what it lies on. Close to straight down and up
	/// they are the corners of its floor and its roof, inside of its bulging sides.
	fn corners(&self) -> Vec<[f32; 3]> {
		let mut found: Vec<[f32; 3]> = Vec::new();
		let Some(body) = &self.body else { return found };
		for up in [-89.0f32, -85.0, -75.0, -60.0, -40.0, -20.0, 0.0, 20.0, 40.0, 60.0, 75.0, 85.0, 89.0] {
			for round in 0..16 {
				let ((y, flat), (x, z)) = (up.to_radians().sin_cos(), (round as f32 * PI / 8.0 + 0.1).sin_cos());
				let out = |p: &[f32; 3]| (p[0] * x + p[2] * z) * flat + p[1] * y;
				let far = body.vertices.iter().map(|v| [v.x, v.y, v.z]).max_by(|p, q| out(p).total_cmp(&out(q)));
				if let Some(p) = far.filter(|p| !found.contains(p)) {
					found.push(p);
				}
			}
		}
		found
	}

	/// The sprung body's bounds. None for a body with its wheels on it: it stands on the
	/// ground, as its wheels would hang over it or sink in it with every move.
	fn hull(&self) -> Option<([f32; 3], [f32; 3])> {
		self.wheel.as_ref()?;
		self.body.as_ref().map(|b| (b.min, b.max))
	}
}

thread_local! {
	/// car_whl.cpp: the windows (the model's third frame) take the stage's [car_reflect]
	/// sky (FUN_004370f0), the view reflected in them each frame giving where on it
	/// (FUN_00437370: u, v = the reflection's x, z halved, + 0.5), blended by the mesh's
	/// alpha; without game.ini alpha_blending they aren't drawn.
	static CAR_REFLECT_TEX: Cell<u32> = const { Cell::new(0) };
	static CAR_WINDOWS_ON: Cell<bool> = const { Cell::new(true) };
	static KNOCK_RND: Cell<u32> = const { Cell::new(1) };
}

/// The car's position last physics step, for drawing between fixed 10 ms steps (so a
/// 60/120/144 Hz screen gets smooth motion instead of 100 Hz stepping).
#[derive(Clone, Copy, Debug, Default)]
struct CarPose {
	pos: [f32; 3],
	yaw: f32,
	steer: f32,
	wheel_spin: f32,
	suspension: Option<Suspension>,
}

impl CarPose {
	fn of(car: &Car) -> Self {
		CarPose { pos: car.pos, yaw: car.yaw, steer: car.steer, wheel_spin: car.wheel_spin, suspension: car.sprung() }
	}
}

/// The car's axes for a yaw angle and up vector (Car::axes without a Car).
fn axes_for(up: &[f32; 3], yaw: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
	let f = [yaw.sin(), 0.0, yaw.cos()];
	let d = f[0] * up[0] + f[1] * up[1] + f[2] * up[2];
	let mut forward = [0f32; 3];
	let mut u = [0f32; 3];
	for k in 0..3 {
		forward[k] = f[k] - up[k] * d;
	}
	let l = (forward[0] * forward[0] + forward[1] * forward[1] + forward[2] * forward[2]).sqrt().max(1e-6);
	for k in 0..3 {
		forward[k] /= l;
		u[k] = up[k];
	}
	let right = [
		u[1] * forward[2] - u[2] * forward[1],
		u[2] * forward[0] - u[0] * forward[2],
		u[0] * forward[1] - u[1] * forward[0],
	];
	(right, u, forward)
}

fn draw_windows(
	r: &Renderer,
	w: &Mesh,
	right: &[f32; 3],
	up: &[f32; 3],
	fwd: &[f32; 3],
	pos: &[f32; 3],
	tint: Option<&[f32; 4]>,
) {
	r.bind(CAR_REFLECT_TEX.get());
	glEnable(GL_BLEND);
	glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
	glDepthMask(GL_FALSE);
	glBegin(GL_TRIANGLES);
	for &i in &w.indices {
		if i as usize >= w.vertices.len() {
			continue;
		}
		let v = &w.vertices[i as usize];
		let mut p = [0.0f32; 3];
		let mut n = [0.0f32; 3];
		let mut d = [0.0f32; 3];
		for k in 0..3 {
			p[k] = pos[k] + right[k] * v.x + up[k] * v.y + fwd[k] * v.z;
			n[k] = right[k] * v.nx + up[k] * v.ny + fwd[k] * v.nz;
			d[k] = p[k] - r.eye[k];
		}
		let dl = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
		if dl > 0.0 {
			for x in d.iter_mut() {
				*x /= dl;
			}
		}
		let dn = 2.0 * (d[0] * n[0] + d[1] * n[1] + d[2] * n[2]);
		let c = v.colour.to_ne_bytes();
		if let Some(tint) = tint {
			glColor4f(tint[0], tint[1], tint[2], c[3] as f32 / 255.0);
		} else {
			glColor4ub(c[0], c[1], c[2], c[3]);
		}
		glTexCoord2f((d[0] - dn * n[0]) * 0.5 + 0.5, (d[2] - dn * n[2]) * 0.5 + 0.5);
		glVertex3f(v.x, v.y, v.z);
	}
	glEnd();
	glDepthMask(GL_TRUE);
	glDisable(GL_BLEND);
	glColor4f(1.0, 1.0, 1.0, 1.0);
}

/// tint: the car's light (0..1 each of R, G, B, and A), or None.
fn draw_car(r: &Renderer, car: &Car, m: &CarModel, windows: bool, phase: i32, tint: Option<&[f32; 4]>, pose: CarPose) {
	let ((right, up, fwd), origin, wheel_y) = car.body_pose(axes_for(&car.up, pose.yaw), pose.pos, pose.suspension);
	glPushMatrix();
	gl_mult_world(&right, &up, &fwd, &origin);
	// A damageable car shows its phase's frame (5, 6, ..) for its body.
	let pf = (5 + phase) as usize;
	if pf < m.frames.len() && m.frames[pf].0.is_some() {
		r.draw_mesh(m.frames[pf].0.as_ref().unwrap(), m.frames[pf].1, tint);
	} else if let Some(body) = &m.body {
		r.draw_mesh(body, m.body_tex, tint);
	}
	if let Some(win) = &m.windows
		&& windows
		&& CAR_WINDOWS_ON.get()
	{
		if CAR_REFLECT_TEX.get() != 0 {
			draw_windows(r, win, &right, &up, &fwd, &origin, tint);
		} else {
			r.draw_mesh(win, m.windows_tex, tint);
		}
	}
	if let Some(wheel) = &m.wheel {
		let wp: [&[f32; 3]; 2] = [&car.spec.wheel_front, &car.spec.wheel_rear];
		for axle in 0..2 {
			let mut side = -1;
			while side <= 1 {
				glPushMatrix();
				let y = wheel_y[2 * axle + usize::from(side > 0)];
				glTranslatef(side as f32 * wp[axle][0], y, wp[axle][2]);
				if axle == 0 {
					gl_rotate(pose.steer * 180.0 / PI, 0.0, 1.0, 0.0);
				}
				if side < 0 {
					gl_rotate(180.0, 0.0, 1.0, 0.0);
				}
				gl_rotate((if side < 0 { -1.0 } else { 1.0 }) * pose.wheel_spin * 180.0 / PI, 1.0, 0.0, 0.0);
				r.draw_mesh(wheel, m.wheel_tex, tint);
				glPopMatrix();
				side += 2;
			}
		}
	}
	glPopMatrix();
}

/// A race time on the overlay (Ovl_Statistics.cpp FUN_00497230, "%02d:%02d:%d"): minutes,
/// seconds, tenths, cut off.
fn format_time(t: f32) -> String {
	let d = ((t.max(0.0) * 1000.0 + 0.5) as i32) / 100;
	format!("{:02}:{:02}:{}", d / 600, d / 10 % 60, d % 10)
}

/// How long a game text shows, fading out (Ovl_Requestors.cpp FUN_00494f10).
const GAME_TEXT_TIME: f32 = 2.75;
/// Seconds before the end of a race can be left with Esc, Enter or Space: after the
/// finish (0x43ac80), when the flag and the text come; otherwise (0x43bd60).
const END_WAIT_FINISH: f32 = 1.5;
const END_WAIT_LOST: f32 = 1.0;

/// opponent.ini [Racer <n> Level <league>] <stage>= behaviour, skill, ... for the n'th
/// opponent, 0..3 (0x419afe).
fn manners(opponents: &IniFile, n: i32, league: i32, stage: i32) -> Opponent {
	Opponent::parse(&split_fields(&opponents.get(&format!("Racer {n} Level {league}"), &stage.to_string()), ','))
}

/// The original's screen (2 across, 2 high) to the overlay.ini's units (Hud_IniFiller.cpp
/// FUN_0047fd20, FUN_00480500).
fn element_at(x: f32, y: f32) -> (f32, f32) {
	((x + 1.0) * 320.0 / UNIT, (1.0 - y) * 240.0 / UNIT)
}

/// Where a face is in its flight to the finish list (FUN_00492980, FUN_00492c70), t seconds
/// after the player's finish: 0..1 of the way, or None before it sets off. The first takes
/// 1.2 s; the others wait for it, 0.2 s apart, and take 0.6 s.
fn face_flight(place: usize, t: f32) -> Option<f32> {
	let (delay, length) = if place == 0 { (0.0, 1.2) } else { (1.2 + 0.2 * place as f32, 0.6) };
	if t < delay { None } else { Some(((t - delay) / length).min(1.0)) }
}

/// What the communicator says as the player's place (1-based) changes (ai_new.cpp ~0x412900):
/// the place of the racer that passed, or was passed, and which.
fn passing(before: i32, now: i32) -> Option<(i32, &'static str)> {
	match now.cmp(&before) {
		std::cmp::Ordering::Greater => Some((now - 1, "passing")),
		std::cmp::Ordering::Less => Some((now + 1, "passed")),
		std::cmp::Ordering::Equal => None,
	}
}

/// Ovl_Portraits.cpp: the racers' faces down the left in race order (game.ini
/// [Portraits] names each car's), the player's outlined; once the player is in
/// (FUN_004940e0), the fastest one's time by each face, the others' "+" how much
/// slower, "--:--:-" for those still driving, the player's blinking.
struct Face {
	car: i32,
	player: bool,
	/// < 0: still racing
	finish: f32,
}

/// A face's place on the screen, moving to its slot (FUN_00492ac0).
struct FaceMove {
	from: [f32; 2],
	at: [f32; 2],
	slot: usize,
	t: f32,
}

const GREEN: [f32; 4] = [118.0 / 255.0, 250.0 / 255.0, 0.0, 1.0];

struct Hud {
	overlay: Overlay,
	lang: Language,

	/// The race's information over the 3D picture, laid out by overlay<car>.ini.
	time_limit: f32,
	/// 0..100
	turbo: f32,
	/// 0..1100
	damage: f32,
	/// frames of the radar's flash still to show
	white: i32,
	/// The game text and how long it has shown (FUN_00494f10): a new one replaces it.
	game_text: String,
	game_text_age: f32,
	/// the speaking racer's, 0..1100
	owner_damage: f32,
	money: i32,
	/// Ovl_Requestors.cpp: 1 paused (P), 2 asking whether to quit (Esc).
	requestor: i32,
	/// game.ini [GFX OPTIONS] overlay_detail, toggled with D (CM_KEYB_D); with it off only
	/// the requestors show.
	shown: bool,
	wrong_way: bool,
	faces: Vec<Face>,
	face_names: Vec<String>,
	/// each car's face on its way to its place
	face_moves: BTreeMap<i32, FaceMove>,
	/// the cars in order as the player finished, and how long ago
	finish_order: Vec<i32>,
	finish_time: f32,
	/// since the start, for the speedometer sliding in and the outline's pulse
	shown_for: f32,

	blink: f32,

	frame_dt: f32,
	/// gfx_flag.cpp: after the finish, a chequered flag waving over the whole picture: a
	/// 17 x 11 grid a little in front of the camera, see-through (alpha 100), its folds
	/// lighter and darker (128..255), textured with s_sfx.pcx's 8 x 6 chequer (each square
	/// two cells of the grid, drawn here as such); game.ini [GFX OPTIONS] finish_flag.
	flag_on: bool,
	flag_clock: f32,
}

impl Default for Hud {
	fn default() -> Self {
		Hud {
			overlay: Overlay::default(),
			lang: Language::default(),
			time_limit: 0.0,
			turbo: 0.0,
			damage: 0.0,
			white: 0,
			game_text: String::new(),
			game_text_age: GAME_TEXT_TIME,
			owner_damage: 0.0,
			money: 0,
			requestor: 0,
			shown: true,
			wrong_way: false,
			faces: Vec::new(),
			face_names: Vec::new(),
			face_moves: BTreeMap::new(),
			finish_order: Vec::new(),
			finish_time: 0.0,
			shown_for: 0.0,
			blink: 0.0,
			frame_dt: 0.0,
			flag_on: true,
			flag_clock: 0.0,
		}
	}
}

impl Hud {
	fn load(&mut self, dir: &str, car: i32, track: &Track, meshes: &mut MeshCache, textures: &TextureManager) {
		if !self.overlay.load(dir, car, track, meshes, textures) {
			eprintln!("race: no overlay{}.ini; no dashboard", car);
		}
		self.lang.load(dir);
	}

	fn say(&mut self, text: i32, default: &str) {
		self.game_text = self.lang.get(text, default);
		self.game_text_age = 0.0;
	}

	fn draw_faces(&mut self, r: &Renderer, dt: f32, finished: bool) {
		// Only with opponents (FUN_00493a40).
		if self.faces.len() < 2 {
			return;
		}
		let Some((sx, sy0)) = self.overlay.origin("PLAYER_0") else { return };
		let Some((_, sy1)) = self.overlay.origin("PLAYER_1") else { return };
		self.blink += dt;
		let mut best = -1.0f32;
		for f in &self.faces {
			if f.finish >= 0.0 && (best < 0.0 || f.finish < best) {
				best = f.finish;
			}
		}
		if finished {
			if self.finish_order.is_empty() {
				self.finish_order = self.faces.iter().map(|f| f.car).collect();
				for m in self.face_moves.values_mut() {
					m.from = m.at;
				}
			}
			self.finish_time += dt;
		}
		let count = self.faces.len();
		for k in 0..count {
			let f = &self.faces[k];
			if f.car < 0 || f.car as usize >= self.face_names.len() {
				continue;
			}
			let el = &self.face_names[f.car as usize];
			let Some((ex, ey)) = self.overlay.origin(el) else { continue };
			let place = self.finish_order.iter().position(|&c| c == f.car).unwrap_or(k);
			let slot = [sx, sy0 + (sy1 - sy0) * k as f32];
			let m = self.face_moves.entry(f.car).or_insert(FaceMove { from: slot, at: slot, slot: k, t: 0.6 });
			// The list at the finish.
			let list_y = 0.5 - 1.5 / count as f32 * place as f32;
			let flight = if finished { face_flight(place, self.finish_time) } else { None };
			let (mut angle, mut zoom) = (0.0, 1.0);
			let (to, way) = if finished {
				let way = flight.unwrap_or(0.0);
				if place == 0 && way < 1.0 {
					angle = way * 720.0;
					zoom = 1.0 + 0.3 * (way * PI).sin();
				}
				(element_at(-0.4, list_y).into(), way)
			} else {
				if m.slot != k {
					*m = FaceMove { from: m.at, at: m.at, slot: k, t: 0.0 };
				}
				m.t += dt;
				(slot, m.t / 0.6)
			};
			let e = ease(way);
			m.at = [m.from[0] + (to[0] - m.from[0]) * e, m.from[1] + (to[1] - m.from[1]) * e];
			let [x, y] = m.at;
			glPushMatrix();
			glTranslatef(x - ex, y - ey, 0.0);
			// FUN_00493640: the opponents see-through (0xb4ffffff) until the finish.
			let alpha = if finished || f.player { 1.0 } else { 180.0 / 255.0 };
			self.overlay.element_coloured(r, el, angle, zoom, 1.0, 0, &[1.0, 1.0, 1.0, alpha]);
			glPopMatrix();
			if f.player
				&& !finished && let Some((ox, oy)) = self.overlay.origin("OVL_PLAYER_OUTLINE")
			{
				// FUN_00493d60: between 0x80 and 0xff grey, 0.6 s either way.
				let c = 1.0 - (127.0 / 255.0) * (self.shown_for % 1.2 / 0.6 - 1.0).abs();
				glPushMatrix();
				glTranslatef(x - ox, y - oy, 0.0);
				self.overlay.element_coloured(r, "OVL_PLAYER_OUTLINE", 0.0, 1.0, 1.0, 0, &[c, c, c, 1.0]);
				glPopMatrix();
			}
			if let Some(way) = flight
				&& !(f.player && self.blink % 0.6 >= 0.3)
			{
				let mut buf = "--:--:-".to_string();
				if f.finish >= 0.0 {
					buf = if f.finish > best {
						format!("+{}", format_time(f.finish - best))
					} else {
						format_time(f.finish)
					};
				}
				let (tx, ty) = element_at(1.0 - 0.9 * ease(way), list_y);
				self.overlay.string_at(&format!("STRING_FINISH_POS_{}", place + 1), tx, ty, &buf);
			}
		}
	}

	/// The communicator (Ovl_Communicator.cpp): sliding in from the left (FUN_0048f0d0:
	/// from -1 to 0.011) for a message, the speaker's portrait, the text, their car's health,
	/// the cop alert lamp.
	fn draw_communicator(&self, r: &Renderer, comm: Option<&Communicator>) {
		let Some(comm) = comm else { return };
		if comm.slide >= 1.0 {
			return;
		}
		let o = &self.overlay;
		glPushMatrix();
		// An offset of -1 (out) to 0.011 (in) from where overlay.ini has it.
		glTranslatef(element_at(0.011 - 1.011 * comm.slide, 0.0).0 - element_at(0.0, 0.0).0, 0.0, 0.0);
		o.element(r, "OVL_COMMUNICATOR_BODY", 0.0, 1.0, 1.0, 0);
		o.element(r, "OVL_COMMUNICATOR_GLAS1", 0.0, 1.0, 1.0, 0);
		o.element(r, "OVL_COMMUNICATOR_GLAS2", 0.0, 1.0, 1.0, 0);
		if !comm.photo.is_empty() {
			o.element(r, &comm.photo, 0.0, 1.0, 1.0, 0);
		}
		if comm.shows_health() {
			o.element(r, "OVL_COMMUNICATOR_HLTH_BK", 0.0, 1.0, 1.0, 0);
			o.element(r, "OVL_COMMUNICATOR_HLTH", 0.0, 1.0, (self.owner_damage / 1100.0).clamp(0.0, 1.0), 0);
		}
		if comm.alert_lit {
			o.element(r, "OVL_COMMUNICATOR_RED_LED", 0.0, 1.0, 1.0, 0);
			o.element(r, "OVL_COMMUNICATOR_RED_GLOW", 0.0, 1.0, 1.0, 0);
		} else {
			o.element(r, "OVL_COMMUNICATOR_RED_LUD", 0.0, 1.0, 1.0, 0);
		}
		for i in 0..4usize {
			o.string(&format!("STRING_{}_COMMUNICATOR", i), if i < comm.lines.len() { &comm.lines[i] } else { " " });
		}
		glPopMatrix();
	}

	fn draw_flag(&mut self, rules: &RaceRules) {
		if !self.flag_on || rules.phase != RaceRules::FINISHED || rules.finished_at < END_WAIT_FINISH {
			return;
		}
		self.flag_clock += self.frame_dt;
		self.overlay.begin_flat();
		let flag_clock = self.flag_clock;
		glDisable(GL_TEXTURE_2D);
		glDisable(GL_ALPHA_TEST);
		glEnable(GL_BLEND);
		glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
		let at = |col: i32, row: i32| -> ([f32; 2], i32) {
			let x = col as f32 * 0.625 - 5.0;
			let y = row as f32 * 0.75 - 3.75;
			// 0x43fe20: a 2 s cycle, 1/32 of a wave a column and 1/64 a row, 1 deep.
			let wave = (PI * (flag_clock + col as f32 / 16.0 + row as f32 / 32.0)).sin();
			let z = 5.0 + wave;
			let shade = (256 - ((wave + 1.0) * 64.0) as i32).clamp(128, 255);
			// As seen at 67.5 degrees across: 2.51 high and 3.34 wide fill the picture at 5.
			([320.0 + x * 5.0 / z / 3.34 * 320.0, 240.0 - y * 5.0 / z / 2.51 * 240.0], shade)
		};
		glBegin(GL_QUADS);
		for row in 0..10 {
			for col in 0..16 {
				let white = ((col / 2) + (row / 2)) % 2 == 0;
				let corner = [[col, row], [col + 1, row], [col + 1, row + 1], [col, row + 1]];
				for c in &corner {
					let (p, shade) = at(c[0], c[1]);
					let v = (if white { shade } else { shade / 6 }) as u8;
					glColor4ub(v, v, v, 100);
					glVertex2f(p[0], p[1]);
				}
			}
		}
		glEnd();
		glColor4f(1.0, 1.0, 1.0, 1.0);
		glDisable(GL_BLEND);
		glEnable(GL_TEXTURE_2D);
	}

	fn draw_requestor(&self, r: &Renderer) {
		if self.requestor == 0 {
			return;
		}
		self.overlay.element(r, "OVL_REQUESTOR_BODY", 0.0, 1.0, 1.0, 0);
		let quit = self.requestor == 2;
		self.overlay.string(
			if quit { "STRING_QUIT_HEADER" } else { "STRING_PAUZE_HEADER" },
			&self.lang.get(if quit { TXT_QUIT_HEADER } else { TXT_PAUSE_HEADER }, if quit { "EINDE" } else { "PAUZE" }),
		);
		if let Some((x, y)) = self.overlay.origin(if quit { "STRING_QUIT_TEXT" } else { "STRING_PAUZE_TEXT" }) {
			self.overlay.text(
				x,
				y,
				&self.lang.get(if quit { TXT_QUIT_1 } else { TXT_PAUSE_1 }, ""),
				0.7,
				&GREEN,
				true,
				false,
				usize::MAX,
			);
			self.overlay.text(
				x,
				y + 18.0,
				&self.lang.get(if quit { TXT_QUIT_2 } else { TXT_PAUSE_2 }, ""),
				0.7,
				&GREEN,
				true,
				false,
				usize::MAX,
			);
		}
	}

	fn draw(
		&mut self,
		r: &Renderer,
		rules: &RaceRules,
		car: &Car,
		position: i32,
		racers: i32,
		comm: Option<&Communicator>,
	) {
		self.overlay.begin();
		self.shown_for += self.frame_dt;
		if !self.shown {
			self.draw_requestor(r);
			return;
		}
		self.draw_flag(rules);
		self.overlay.begin();
		self.draw_faces(r, self.frame_dt, rules.phase == RaceRules::FINISHED);
		self.draw_communicator(r, comm);
		let o = &self.overlay;
		let lang = &self.lang;
		if let Some(comm) = comm
			&& comm.arrow != 0
		{
			const ARROWS: [&str; 4] =
				["OVL_DIRECTION_GOLEFT", "OVL_DIRECTION_GORIGHT", "OVL_DIRECTION_GOBOTH", "OVL_DIRECTION_GOZIGZAG"];
			o.element(r, ARROWS[(comm.arrow - 2).clamp(0, 3) as usize], 0.0, 1.0, 1.0, 0);
		}
		// FLITS: the screen white for a frame or two (palette 235,235,235).
		if self.white > 0 {
			o.begin_flat();
			glDisable(GL_TEXTURE_2D);
			glColor4f(0.92, 0.92, 0.92, 1.0);
			glBegin(GL_TRIANGLE_STRIP);
			glVertex2f(0.0, 0.0);
			glVertex2f(640.0, 0.0);
			glVertex2f(0.0, 480.0);
			glVertex2f(640.0, 480.0);
			glEnd();
			glColor4f(1.0, 1.0, 1.0, 1.0);
			glEnable(GL_TEXTURE_2D);
			self.white -= 1;
			o.begin();
		}
		// The speedometer, with the money, slides in from the right (FUN_0048ee50,
		// FUN_0048f140: from 1 to 0).
		glPushMatrix();
		glTranslatef((1.0 - ease(self.shown_for / SLIDE_IN)) * element_at(0.0, 0.0).0, 0.0, 0.0);
		// 160 degrees for 0..200 km/h.
		o.element(r, "OVL_SPEEDOMETER_BODY", 0.0, 1.0, 1.0, 0);
		o.element(r, "OVL_SPEEDOMETER_STRIPES", 0.0, 1.0, 1.0, 0);
		o.element(r, "OVL_SPEEDOMETER_DIAL", car.speed_kmh().min(200.0) / 200.0 * 160.0, 1.0, 1.0, 0);
		o.element(r, "OVL_SPEEDOMETER_DOP", 0.0, 1.0, 1.0, 0);
		// The damage bar fills across (Ovl_Communicator: x scale damage / 1100).
		o.element(r, "OVL_SPEEDOMETER_HLTH_BK", 0.0, 1.0, 1.0, 0);
		o.element(r, "OVL_SPEEDOMETER_HLTH", 0.0, 1.0, (self.damage / 1100.0).clamp(0.0, 1.0), 0);
		// The turbo gauge: 180 degrees for a full tank.
		o.element(r, "OVL_SPEEDOMETER_TURBODIAL", self.turbo / 100.0 * 180.0, 1.0, 1.0, 0);
		o.element(r, "OVL_SPEEDOMETER_TURBODOP", 0.0, 1.0, 1.0, 0);
		// The lamps: red from 80% damage, green with the turbo nearly gone (0x489c10).
		let red = self.damage >= 0.8 * 1100.0;
		let green = self.turbo <= 20.0;
		o.element(r, if red { "OVL_SPEEDOMETER_RED_LED" } else { "OVL_SPEEDOMETER_RED_LUD" }, 0.0, 1.0, 1.0, 0);
		if red {
			o.element(r, "OVL_SPEEDOMETER_RED_GLOW", 0.0, 1.0, 1.0, 0);
		}
		o.element(r, if green { "OVL_SPEEDOMETER_GRN_LED" } else { "OVL_SPEEDOMETER_GRN_LUD" }, 0.0, 1.0, 1.0, 0);
		if green {
			o.element(r, "OVL_SPEEDOMETER_GRN_GLOW", 0.0, 1.0, 1.0, 0);
		}
		o.element(r, "OVL_SPEEDOMETER_GLAS", 0.0, 1.0, 1.0, 0);
		let buf = format!("{:06}", self.money.clamp(0, 999999));
		o.string("STRING_EURO_SIGN", "");
		o.string("STRING_EURO_MONEY", &buf);
		o.string("STRING_DAMAGE_TXT", &lang.get(TXT_DAMAGE, "SCHADE"));
		glPopMatrix();
		// Ovl_Statistics.cpp FUN_00496b10: the lap's time (timer 0), the chase's clock.
		o.string("STRING_RACE_TIME_VALUE", &format_time(rules.lap_time()));
		if self.time_limit > 0.0 {
			o.string("STRING_COUNTDOWN_TIMER", &format_time(self.time_limit - rules.time));
		}
		let buf = format!("{} {}/{}", lang.get(TXT_LAP, "RONDE"), rules.lap.min(rules.laps), rules.laps);
		o.string("STRING_CUR_LAP", &buf);
		let buf = format!("{} {}/{}", lang.get(TXT_POS, "POSITIE"), position, racers);
		o.string("STRING_CUR_POS", &buf);
		if self.wrong_way && rules.phase == RaceRules::RACING {
			o.element(r, "OVL_TURNAROUND_FRAME", 0.0, 1.0, 1.0, 0);
		}
		self.draw_requestor(r);
		let o = &self.overlay;
		// 3, 2, 1, go (Ovl_Start.cpp FUN_00496110): each digit appears at scale 1 and
		// over 0.9 s grows to 9 while fading out; GO does the same over 1.0 s.
		if let Some((n, fr)) = rules.digit() {
			o.element_faded(r, &format!("OVL_START_DIGIT_{}", n), 0.0, 1.0 + 8.0 * fr, 1.0, 0, 1.0 - fr);
		} else if rules.phase == RaceRules::RACING && rules.since_go < 1.0 {
			let fr = rules.since_go.clamp(0.0, 1.0);
			o.element_faded(r, "OVL_START_GO", 0.0, 1.0 + 8.0 * fr, 1.0, 0, 1.0 - fr);
		}
		if self.game_text_age < GAME_TEXT_TIME && !self.game_text.is_empty() {
			o.string_faded("STRING_GAME_TEXT", &self.game_text, 1.0 - self.game_text_age / GAME_TEXT_TIME);
		}
		// Ovl_Requestors.cpp FUN_004950c0, the screen's states 5 (finish), 6 (total loss),
		// 7 (arrest, which the
		// original never gets to) and 12 (time up); the texts are the overlay's own.
		let end = match rules.phase {
			RaceRules::TIME_UP => Some("STRING_TIME_UP"),
			RaceRules::TOTAL_LOSS => Some("STRING_TOTAL_LOSS"),
			_ => None,
		};
		if let Some(end) = end {
			o.string("STRING_RACE_OVER", "");
			o.string(end, "");
		} else if rules.phase == RaceRules::FINISHED && rules.finished_at >= END_WAIT_FINISH {
			o.string("STRING_FINISH_TEXT", "");
		}
	}
}

/// Damage (car_dmg.cpp, damage.ini): each knock past a car's threshold costs 25..45
/// points of 1100, by the impulse (impact speed in game units/s times a mass: the other
/// car's, or half its own against a wall). It only shows: the windows go, then the
/// lights; 1099 is a total loss. Damage changes nothing in how the car drives.
#[derive(Clone)]
struct DamageModel {
	/// computer cars
	min_imp: f32,
	max_imp: f32,
	/// the player's
	min_player: f32,
	max_player: f32,
	/// [Damageable Cars]
	window: i32,
	lights: i32,
	/// [Damage Models] last field
	smoke_front: bool,
	/// ... its phase meshes: frames 5, 6, ..
	phases: Vec<String>,
}

impl Default for DamageModel {
	fn default() -> Self {
		DamageModel {
			min_imp: 70000.0,
			max_imp: 90000.0,
			min_player: 50000.0,
			max_player: 90000.0,
			window: 1101,
			lights: 1101,
			smoke_front: true,
			phases: Vec::new(),
		}
	}
}

/// [Damageable Car Objects]: the pieces drawn on a car (over its body) in one phase:
/// attached at pos (its own pivot, y 1 lower), past `damaged` bent to pos2 turned by rot
/// (degrees), and past `detached` (4 s on at least) off: gone, or lying on the road.
#[derive(Clone)]
struct DamagePart {
	anim: String,
	pos: [f32; 3],
	pos2: [f32; 3],
	rot: [f32; 3],
	damaged: i32,
	detached: i32,
	remove: bool,
}

impl Default for DamagePart {
	fn default() -> Self {
		DamagePart {
			anim: String::new(),
			pos: [0.0; 3],
			pos2: [0.0; 3],
			rot: [0.0; 3],
			damaged: 1101,
			detached: 1101,
			remove: false,
		}
	}
}

struct DamageTable {
	min_points: i32,
	max_points: i32,
	models: BTreeMap<String, DamageModel>,
	/// by phase mesh name
	parts: BTreeMap<String, Vec<DamagePart>>,
}

impl Default for DamageTable {
	fn default() -> Self {
		DamageTable { min_points: 25, max_points: 45, models: BTreeMap::new(), parts: BTreeMap::new() }
	}
}

impl DamageTable {
	fn load(&mut self, dir: &str) {
		let mut ini = IniFile::default();
		let p = find_file_ci(dir, "damage.ini");
		if p.is_empty() || !ini.load(&p) {
			return;
		}
		self.min_points = ini.get_int("Damage Limits", "min", self.min_points);
		self.max_points = ini.get_int("Damage Limits", "max", self.max_points);
		let mut cars: BTreeMap<String, Vec<String>> = BTreeMap::new();
		for i in 0..ini.get_int("Damageable Cars", "count", 0) {
			let f = split_fields(&ini.get("Damageable Cars", &i.to_string()), ',');
			if f.len() >= 3 {
				cars.insert(lower(&f[0]), f);
			}
		}
		for k in ini.keys("Damageable Car Objects") {
			let f = split_fields(&ini.get("Damageable Car Objects", &k), ',');
			if f.len() < 14 || !k.chars().next().is_some_and(|c| c.is_ascii_digit()) {
				continue;
			}
			let mut part = DamagePart { anim: f[1].clone(), ..Default::default() };
			for a in 0..3 {
				part.pos[a] = atof(&f[2 + a]) as f32;
				part.pos2[a] = atof(&f[5 + a]) as f32;
				part.rot[a] = atof(&f[8 + a]) as f32;
			}
			part.damaged = atoi(&f[11]);
			part.detached = atoi(&f[12]);
			part.remove = atoi(&f[13]) != 0;
			self.parts.entry(lower(&f[0])).or_default().push(part);
		}
		for i in 0..ini.get_int("Damage Models", "count", 0) {
			let f = split_fields(&ini.get("Damage Models", &i.to_string()), ',');
			if f.len() < 6 {
				continue;
			}
			let mut m = DamageModel {
				min_imp: atof(&f[1]) as f32,
				max_imp: atof(&f[2]) as f32,
				min_player: atof(&f[3]) as f32,
				max_player: atof(&f[4]) as f32,
				..Default::default()
			};
			if f.len() >= 7 {
				m.smoke_front = atoi(&f[6]) != 0;
			}
			if let Some(c) = cars.get(&lower(&f[5])) {
				m.window = atoi(&c[1]);
				m.lights = atoi(&c[2]);
				for field in c.iter().skip(3) {
					if !field.is_empty() {
						m.phases.push(lower(field));
					}
				}
			}
			self.models.insert(lower(&f[0]), m);
		}
	}

	fn get(&self, set: &str) -> DamageModel {
		self.models.get(&lower(set)).cloned().unwrap_or_default()
	}
}

/// Where it last drove on the road, for putting it back: a few seconds' worth, so the
/// spot isn't the one it just crashed from.
#[derive(Clone, Copy)]
struct Safe {
	pos: [f32; 3],
	yaw: f32,
	time: f32,
}

/// The pieces of the current damage phase (FUN_00425490..FUN_00425be0).
struct Piece {
	def: DamagePart,
	mesh: Option<Rc<Mesh>>,
	tex: u32,
	state: i32,
	bent_at: f32,
}

impl Piece {
	const ON: i32 = 0;
	const BENT: i32 = 1;
	const OFF: i32 = 2;
}

/// 0x44ec9b, 0..10: half the speed sideways, and how much faster or slower the rear wheels
/// turn than the car goes, m/s.
fn slip_level(car: &Car) -> i32 {
	let (right, _, fwd) = car.axes();
	let vl = car.vel[0] * right[0] + car.vel[2] * right[2];
	let vf = car.vel[0] * fwd[0] + car.vel[2] * fwd[2];
	let spin = car.wheel_speed[1] * car.spec.wheel_radius / UNITS - vf;
	if car.airborne { 0 } else { ((0.5 * vl).hypot(spin) as i32).clamp(0, 10) }
}

/// One car in the race, with its driver (the player or the computer).
struct Racer {
	car: Car,
	model: CarModel,
	ai: AiDriver,
	rules: RaceRules,
	player: bool,
	traffic: bool,
	/// CAR_CFG.INI racer
	entry: i32,
	/// The police (TrackObject type 9): waiting by the road until a racer comes by, then
	/// after it; it gives up when left far behind.
	police: i32,
	chase_time: f32,
	siren: i32,
	/// a chasing cop's: whom (racers[])
	target: usize,
	plan: CopPlan,
	/// a racer's: how long stopped with a cop beside
	/// a computer racer the police took off the road
	/// ai_supercop.cpp: D.T. Harry's humvee (TrackObject type 28), after the player from
	/// the moment it sees it to the end.
	supercop: bool,
	/// A police car of a path (game/paths.rs; its index in the paths): out of sight until the
	/// player comes by, then driving out along it.
	path: Option<usize>,
	hidden: bool,
	/// FUN_004a8200: the car's light, R, G, B: the road's colour under it, followed; the
	/// stage's ambient light comes on top.
	light: [f32; 3],
	/// its engine heard by the player
	engine_voice: i32,
	/// a traffic car sounding its horn at the player (the voice; one car at a time)
	horn: Option<i32>,
	/// opponent.ini's words for it, and whether it is at the player now (IRRITATING,
	/// AGGRESSIVE or PUSHING).
	manners: Opponent,
	provoked: bool,
	/// The speed limit of the zone it is in, m/s.
	zone_limit: f32,
	/// last frame's, for the communicator
	was_police: i32,
	/// a traffic car's chunk last frame
	was_chunk: i32,
	safe: Vec<Safe>,
	/// How long it has been spinning wildly, s.
	wild: f32,
	damage_model: DamageModel,
	/// 0..1100
	damage: f32,
	pieces: Vec<Piece>,
	phase: i32,
	/// clock of the last knock: 60 ms between two
	last_hit: f32,
	/// clock of its last puff of smoke as a wreck
	last_smoke: f32,
	/// state before the current physics step, for drawing between steps
	prev_pos: [f32; 3],
	prev_yaw: f32,
	prev_steer: f32,
	prev_wheel_spin: f32,
	prev_suspension: Option<Suspension>,
}

impl Default for Racer {
	fn default() -> Self {
		Racer {
			car: Car::default(),
			model: CarModel::default(),
			ai: AiDriver::default(),
			rules: RaceRules::default(),
			player: false,
			traffic: false,
			entry: 0,
			police: Racer::NONE,
			chase_time: 0.0,
			siren: 0,
			target: 0,
			plan: CopPlan::default(),
			supercop: false,
			path: None,
			hidden: false,
			light: [255.0; 3],
			engine_voice: 0,
			horn: None,
			manners: Opponent::parse(&[]),
			provoked: false,
			zone_limit: 0.0,
			was_police: Racer::NONE,
			was_chunk: -1,
			safe: Vec::new(),
			wild: 0.0,
			damage_model: DamageModel::default(),
			damage: 0.0,
			pieces: Vec::new(),
			phase: 0,
			last_hit: -1.0,
			last_smoke: -1.0,
			prev_pos: [0.0; 3],
			prev_yaw: 0.0,
			prev_steer: 0.0,
			prev_wheel_spin: 0.0,
			prev_suspension: None,
		}
	}
}

impl Racer {
	const NONE: i32 = 0;
	const WAITING: i32 = 1;
	const CHASING: i32 = 2;
	const GAVE_UP: i32 = 3;
	/// A path's police car driving along it, and stopped at its end.
	const ON_PATH: i32 = 4;
	const PARKED: i32 = 5;

	/// The car's drawn pose, interpolated between the last two physics steps; a jump
	/// (respawn, teleport, path vehicle) draws the current pose instead.
	fn pose(&self, alpha: f32) -> CarPose {
		let cur = CarPose::of(&self.car);
		if self.hidden {
			return cur;
		}
		let dx = cur.pos[0] - self.prev_pos[0];
		let dy = cur.pos[1] - self.prev_pos[1];
		let dz = cur.pos[2] - self.prev_pos[2];
		if dx * dx + dy * dy + dz * dz > 100.0 * 100.0 {
			return cur;
		}
		let a = alpha.clamp(0.0, 1.0);
		CarPose {
			pos: [self.prev_pos[0] + dx * a, self.prev_pos[1] + dy * a, self.prev_pos[2] + dz * a],
			yaw: self.prev_yaw + (cur.yaw - self.prev_yaw) * a,
			steer: self.prev_steer + (cur.steer - self.prev_steer) * a,
			wheel_spin: self.prev_wheel_spin + (cur.wheel_spin - self.prev_wheel_spin) * a,
			suspension: cur.suspension.map(|s| self.prev_suspension.map_or(s, |p| p.lerp(&s, a))),
		}
	}

	/// FUN_00425310: one knock with impulse imp; true if it did damage.
	fn hit(&mut self, t: &DamageTable, imp: f32, clock: f32, invulnerable: bool) -> bool {
		let soon = clock - self.last_hit < 0.06;
		self.last_hit = clock;
		let lo = if self.player { self.damage_model.min_player } else { self.damage_model.min_imp };
		let hi = if self.player { self.damage_model.max_player } else { self.damage_model.max_imp };
		if soon || imp <= lo || invulnerable || hi <= lo {
			return false;
		}
		let imp = imp.min(hi);
		self.damage =
			(self.damage + t.min_points as f32 + (imp - lo) * (t.max_points - t.min_points) as f32 / (hi - lo))
				.floor()
				.min(1100.0);
		true
	}

	/// FUN_00419450: a rival (0x4197f2), a police car (0x407300, 0x41ed30) or the player
	/// (0x44ea60) turning at over 10 rad/s, about any axis, for a quarter of a second "has
	/// been corrected". Lying on its roof is not (but see Hunt::RolledOver).
	fn spins_wildly(&mut self, dt: f32) -> bool {
		let tilting = self.car.suspension.map_or(0.0, |s| s.pitch_rate.abs().max(s.roll_rate.abs()));
		let fast = self.car.yaw_rate.abs().max(tilting) > 10.0;
		self.wild = if fast && !self.traffic { self.wild + dt } else { 0.0 };
		let corrected = self.wild > 0.25;
		if corrected {
			self.wild = 0.0;
		}
		corrected
	}

	fn respawn(&mut self, world: &CollisionWorld, clock: f32, track: &Track, busy: &[i32]) {
		// FUN_0040e5a0: from the car's chunk on, up to ten of them, the first with a node
		// of the drive map on the car's side of the road without a car on it (busy: the
		// nodes of all): put there, 20 above the road, facing along the chunk.
		let n = track.road.chunks.len() as i32;
		if let Some(lanes) = &self.ai.race_lanes
			&& n > 0
		{
			let with = !self.ai.against;
			let chunks: Vec<i32> = track.drive.iter().map(|d| world.nearest_chunk(d.pos[0], d.pos[2], -1)).collect();
			for c in (0..10).map(|i| (self.car.chunk.max(0) + i) % n) {
				let found = (0..track.drive.len())
					.find(|&i| chunks[i] == c && lanes.get(i) == Some(&with) && !busy.contains(&(i as i32)));
				let Some(i) = found else { continue };
				let (a, b) = (track.road_centre(c), track.road_centre(c + 1));
				let yaw = (b[0] - a[0]).atan2(b[2] - a[2]) + if with { 0.0 } else { PI };
				let pos = track.drive[i].pos;
				self.car.place_at(world, &pos, yaw);
				self.car.pos[1] += 20.0;
				self.safe = vec![Safe { pos, yaw, time: clock - 2.0 }];
				self.ai.node = -1;
				return;
			}
		}
		// Nowhere near: back where it last drove well.
		if self.safe.is_empty() {
			return;
		}
		let mut best = self.safe[0];
		for sp in &self.safe {
			if sp.time <= clock - 2.0 {
				best = *sp;
			}
		}
		self.car.place_at(world, &best.pos, best.yaw);
		let mut keep = best;
		keep.time = clock - 2.0;
		self.safe = vec![keep];
		self.ai.node = -1;
	}

	fn remember(&mut self, clock: f32) {
		if !self.car.airborne
			&& !self.car.on_grass
			&& self.car.speed_kmh() > 15.0
			&& (self.safe.is_empty() || clock - self.safe.last().unwrap().time > 0.5)
		{
			self.safe.push(Safe { pos: self.car.pos, yaw: self.car.yaw, time: clock });
			if self.safe.len() > 20 {
				self.safe.remove(0);
			}
		}
	}

	fn racing(&self) -> bool {
		!self.traffic && self.police == Racer::NONE
	}

	/// Ranking: finished first, by time; then by distance driven.
	fn score(&self) -> f32 {
		if self.rules.phase == RaceRules::FINISHED { 1e9 - self.rules.time } else { self.rules.progress }
	}
}

/// A piece come off a car, lying where it fell (FUN_00425850: an Ipion body let go at
/// rest; the port lays it on the ground). It stays for the race.
struct Debris {
	pos: [f32; 3],
	yaw: f32,
	def: DamagePart,
	mesh: Rc<Mesh>,
	tex: u32,
}

/// A damage phase's pieces on the car, all attached.
fn set_phase(
	rc: &mut Racer,
	phase: i32,
	t: &DamageTable,
	track: &Track,
	meshes: &mut MeshCache,
	textures: &TextureManager,
) {
	rc.phase = phase;
	rc.pieces.clear();
	if phase as usize >= rc.damage_model.phases.len() {
		return;
	}
	let Some(parts) = t.parts.get(&rc.damage_model.phases[phase as usize]) else { return };
	// Parts with damaged = 0 exist on a pristine car too (they bend at the first
	// damage); only damaged >= 1101 is the never-damaged sentinel, handled in
	// update_pieces.
	for d in parts {
		let mut p = Piece { def: d.clone(), mesh: None, tex: 0, state: Piece::ON, bent_at: 0.0 };
		if let Some(f) = track.animation(&d.anim)
			&& !f.is_empty()
		{
			p.mesh = meshes.get(&f[0].mesh);
			p.tex = textures.get(&f[0].texture);
		}
		rc.pieces.push(p);
	}
}

/// After the damage changed: pieces bend, come off (sound, a piece on the road unless it
/// just goes), and with all of a phase's off the next phase's body and pieces come.
#[allow(clippy::too_many_arguments)]
fn update_pieces(
	rc: &mut Racer,
	clock: f32,
	t: &DamageTable,
	track: &Track,
	meshes: &mut MeshCache,
	textures: &TextureManager,
	world: &CollisionWorld,
	debris: &mut Vec<Debris>,
	sound: &mut dyn FnMut(),
) {
	let mut all_off = !rc.pieces.is_empty();
	for p in rc.pieces.iter_mut() {
		let d = &p.def;
		if d.damaged >= 1101 {
			continue;
		}
		if p.state == Piece::ON && rc.damage > d.damaged as f32 {
			p.state = Piece::BENT;
			p.bent_at = clock;
		}
		if p.state == Piece::BENT && clock - p.bent_at >= 4.0 && rc.damage > d.detached as f32 {
			p.state = Piece::OFF;
			sound();
			if !d.remove
				&& let Some(mesh) = &p.mesh
			{
				let (right, up, fwd) = rc.car.axes();
				let mut pos = [0.0f32; 3];
				for a in 0..3 {
					pos[a] = rc.car.pos[a] + right[a] * d.pos2[0] + up[a] * d.pos2[1] + fwd[a] * d.pos2[2];
				}
				if let Some(g) = world.ground(pos[0], pos[2], pos[1] + 20.0, rc.car.chunk) {
					pos[1] = g.y;
				}
				debris.push(Debris { pos, yaw: rc.car.yaw, def: d.clone(), mesh: mesh.clone(), tex: p.tex });
			}
		}
		all_off = all_off && p.state == Piece::OFF;
	}
	if all_off
		&& (rc.phase as usize + 1) < rc.damage_model.phases.len()
		&& ((5 + rc.phase + 1) as usize) < rc.model.frames.len()
	{
		set_phase(rc, rc.phase + 1, t, track, meshes, textures);
	}
}

/// The pieces in the car's frame: attached at pos (1 lower), bent at pos2 turned by rot
/// (FUN_004a5a40: z, then x, then y).
fn draw_pieces(r: &Renderer, rc: &Racer, pose: CarPose) {
	if rc.pieces.is_empty() {
		return;
	}
	let ((right, up, fwd), origin, _) = rc.car.body_pose(axes_for(&rc.car.up, pose.yaw), pose.pos, pose.suspension);
	glPushMatrix();
	gl_mult_world(&right, &up, &fwd, &origin);
	for p in &rc.pieces {
		let Some(mesh) = &p.mesh else { continue };
		if p.state == Piece::OFF {
			continue;
		}
		let d = &p.def;
		glPushMatrix();
		if p.state == Piece::BENT {
			glTranslatef(d.pos2[0], d.pos2[1], d.pos2[2]);
			gl_rotate(d.rot[1], 0.0, 1.0, 0.0);
			gl_rotate(d.rot[0], 1.0, 0.0, 0.0);
			gl_rotate(d.rot[2], 0.0, 0.0, 1.0);
		} else {
			glTranslatef(d.pos[0], d.pos[1] - 1.0, d.pos[2]);
		}
		r.draw_mesh(mesh, p.tex, None);
		glPopMatrix();
	}
	glPopMatrix();
}

/// The steering (-1..1) from the two keys: each one's action rises and falls at 2/s by itself
/// (FUN_0046f530, CInputDevice.cpp FUN_004f0df0), so going over from one to the other turns
/// the wheels at twice that.
fn steer_ramp(keys: &mut [f32; 2], left: bool, right: bool, dt: f32) -> f32 {
	for (k, held) in keys.iter_mut().zip([left, right]) {
		*k = (*k + if held { 2.0 * dt } else { -2.0 * dt }).clamp(0.0, 1.0);
	}
	keys[1] - keys[0]
}

/// The accelerator and brake of the keys or a joypad (FUN_0046f530): while held each climbs
/// by itself, the accelerator by 300% and the brake by 320% a second (FUN_0046f2a0,
/// FUN_0046f2e0; 5769d4, 5769d8); let go it is off at once.
fn pedal_ramp(pedals: &mut [f32; 2], throttle: bool, brake: bool, dt: f32) -> [f32; 2] {
	for (k, (held, rate)) in pedals.iter_mut().zip([(throttle, 3.0), (brake, 3.2)]) {
		*k = if held { (*k + rate * dt).min(1.0) } else { 0.0 };
	}
	*pedals
}

/// The accelerator and brake from a control device's: input.cpp FUN_0046f530, FUN_0046f960.
fn pad_pedals(device: i32, throttle: f32, brake: f32) -> (f32, f32) {
	if device == 3 {
		return ((throttle - brake).max(0.0), (brake - throttle).max(0.0));
	}
	(if throttle > 0.5 { 1.0 } else { 0.0 }, if brake > 0.5 { 1.0 } else { 0.0 })
}

/// Two cars touching: pushed apart, the speed along the line between them shared out as
/// a slightly bouncy collision of their masses, turning them if it is off their middles.
/// Each car is two circles, front and back. traffic: which of them is a traffic car, of
/// CAR_CFG.INI's mass and its own material. The speed they met at (m/s), 0 if they didn't.
fn collide(a: &mut Car, b: &mut Car, traffic: [bool; 2]) -> f32 {
	let circles = |c: &Car| -> [[f32; 2]; 2] {
		let fx = c.yaw.sin();
		let fz = c.yaw.cos();
		let fa = c.spec.wheel_front[2].abs();
		let ra = c.spec.wheel_rear[2].abs();
		[[c.pos[0] + fx * fa, c.pos[2] + fz * fa], [c.pos[0] - fx * ra, c.pos[2] - fz * ra]]
	};
	if (a.pos[1] - b.pos[1]).abs() > 15.0 {
		return 0.0;
	}
	let ca = circles(a);
	let cb = circles(b);
	// About the bodies' half width (the wheels sit a little inside it).
	let ra = a.spec.wheel_front[0].max(a.spec.wheel_rear[0]) + 3.5;
	let rb = b.spec.wheel_front[0].max(b.spec.wheel_rear[0]) + 3.5;
	for p in &ca {
		for q in &cb {
			let dx = q[0] - p[0];
			let dz = q[1] - p[1];
			let d2 = dx * dx + dz * dz;
			let r = ra + rb;
			if d2 >= r * r || d2 < 1e-6 {
				continue;
			}
			let d = d2.sqrt();
			let nx = dx / d;
			let nz = dz / d;
			// Positional correction shared by inverse mass.
			let push = r - d;
			let ma = if traffic[0] { a.spec.knock_mass } else { a.spec.mass };
			let mb = if traffic[1] { b.spec.knock_mass } else { b.spec.mass };
			a.pos[0] -= nx * push * (mb / (ma + mb));
			a.pos[2] -= nz * push * (mb / (ma + mb));
			b.pos[0] += nx * push * (ma / (ma + mb));
			b.pos[2] += nz * push * (ma / (ma + mb));
			// Between the circles, from each car's mass centre.
			let at = [p[0] + nx * ra, p[1] + nz * ra];
			let from = |c: &Car| {
				let m = c.mass_point();
				[(at[0] - m[0]) / car::UNITS, (at[1] - m[1]) / car::UNITS]
			};
			let (qa, qb) = (from(a), from(b));
			let (va, vb) = (a.speed_at(qa), b.speed_at(qb));
			let (n, t) = ([nx, nz], [-nz, nx]);
			let along = |d: [f32; 2]| (vb[0] - va[0]) * d[0] + (vb[1] - va[1]) * d[1];
			let rel = along(n);
			if rel < 0.0 {
				let (bounce, friction) = if traffic[0] || traffic[1] {
					(car::TRAFFIC_RESTITUTION, car::TRAFFIC_FRICTION)
				} else {
					(car::RESTITUTION, car::CAR_FRICTION)
				};
				let j = -(1.0 + bounce) * rel / (a.give(qa, n, ma) + b.give(qb, n, mb));
				// Their sides rub, as hard as the knock allows.
				let rub = (-along(t) / (a.give(qa, t, ma) + b.give(qb, t, mb))).clamp(-friction * j, friction * j);
				let push = [j * nx + rub * t[0], j * nz + rub * t[1]];
				a.knock(qa, [-push[0], -push[1]], ma);
				b.knock(qb, push, mb);
			}
			return (-rel).max(0.0);
		}
	}
	0.0
}

/// Two distinct elements of a slice, both mutable.
fn pair_mut<T>(v: &mut [T], i: usize, j: usize) -> (&mut T, &mut T) {
	assert!(i != j);
	if i < j {
		let (a, b) = v.split_at_mut(j);
		(&mut a[i], &mut b[0])
	} else {
		let (a, b) = v.split_at_mut(i);
		(&mut b[0], &mut a[j])
	}
}

struct TrafficKind {
	spec: CarSpec,
	weight: i32,
	flags: u32,
}

/// The stage's traffic (traffic.ini [Traffic Track <n>]: vehicles from CAR_CFG.INI
/// [traffic] with weights, and how many may be about at once going the race's way
/// (MAX_TRAFFIC_RIGHT) and against it (MAX_TRAFFIC_LEFT)). Cars appear on the drive map's
/// lanes at the edge of sight before the player and disappear again beyond it.
#[derive(Default)]
struct TrafficPlan {
	kinds: Vec<TrafficKind>,
	/// traffic.ini RANDOM; without it the kinds come in turn, their weight being how many.
	random: bool,
	made: i32,
	max_with: i32,
	max_against: i32,
}

impl TrafficPlan {
	fn load(&mut self, dir: &str, stage: i32) {
		let mut ini = IniFile::default();
		let p = find_file_ci(dir, "traffic.ini");
		if p.is_empty() || !ini.load(&p) {
			return;
		}
		let sec = format!("Traffic Track {}", stage);
		let count = ini.get_int(&sec, "COUNT", 0);
		for i in 0..count {
			let f = split_fields(&ini.get(&sec, &i.to_string()), ',');
			if f.is_empty() {
				continue;
			}
			// FUN_00413a10: [flag, ...] name, weight.
			let name = &f[f.len().saturating_sub(2)];
			let entry = CarSpec::find(dir, "traffic", name);
			let mut k = TrafficKind { spec: CarSpec::default(), weight: 1, flags: 0 };
			if entry < 0 || !k.spec.load(dir, "traffic", entry, 0, 0, 0, 0).is_empty() {
				continue;
			}
			if f.len() > 1 {
				k.weight = atoi(&f[f.len() - 1]);
				k.flags = f[..f.len() - 2].iter().fold(0, |a, w| a | traffic_flag::named(w));
			}
			self.kinds.push(k);
		}
		self.random = ini.get_int(&sec, "RANDOM", 0) != 0;
		self.max_with = ini.get_int(&sec, "MAX_TRAFFIC_RIGHT", 0);
		self.max_against = ini.get_int(&sec, "MAX_TRAFFIC_LEFT", 0);
	}

	/// FUN_00413cf0.
	fn pick(&mut self, r: u32) -> Option<&TrafficKind> {
		let at = if self.random { (r % 100) as i32 } else { self.made + 1 };
		self.made += 1;
		let mut sum = 0;
		for k in &self.kinds {
			sum += k.weight;
			if sum >= at {
				return Some(k);
			}
		}
		// More cars than the list has: round again.
		self.made = 1;
		self.kinds.first()
	}
}

/// The drive map's nodes with a car on them.
fn nodes_taken(racers: &[Racer]) -> Vec<i32> {
	racers.iter().filter(|r| !r.hidden).map(|r| r.ai.node).collect()
}

fn load_model(track: &Track, meshes: &mut MeshCache, textures: &TextureManager, anim: &str) -> CarModel {
	let mut model = CarModel::default();
	if let Some(f) = track.animation(anim) {
		for af in f {
			model.frames.push((meshes.get(&af.mesh), textures.get(&af.texture)));
		}
		let mut frame = |i: usize, mesh: &mut Option<Rc<Mesh>>, tex: &mut u32| {
			if i < f.len() {
				*mesh = meshes.get(&f[i].mesh);
				*tex = textures.get(&f[i].texture);
			}
		};
		frame(0, &mut model.body, &mut model.body_tex);
		frame(1, &mut model.wheel, &mut model.wheel_tex);
		frame(2, &mut model.windows, &mut model.windows_tex);
		// The police cars' wheels are part of the body, and these frames only a sliver to
		// fill the place (gen_anim.ini: dummy.d3d).
		let dummy = |i: usize| f.get(i).is_some_and(|f| f.mesh.to_ascii_lowercase().starts_with("dummy"));
		if dummy(1) {
			model.wheel = None;
		}
		if dummy(2) {
			model.windows = None;
		}
	}
	model
}

/// Where a race's dice start: with the clock (FUN_004264b0, GetTickCount), so no two are alike.
/// Testing: with A2_FAST always the same.
fn luck() -> u32 {
	if getenv("A2_FAST").is_some() {
		return 0;
	}
	let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
	(now.map_or(0, |t| t.as_millis() as u32)).wrapping_mul(0x9e37_79b1)
}

fn random(rnd: &mut u32) -> u32 {
	*rnd = rnd.wrapping_mul(1103515245).wrapping_add(12345);
	*rnd >> 8
}

/// A model's pickup radius (Mesh.c FUN_004bf5e0): the XZ half-diagonal of its bounds.
fn mesh_radius_xz(m: &Mesh) -> f32 {
	let hx = (m.max[0] - m.min[0]) / 2.0;
	let hz = (m.max[2] - m.min[2]) / 2.0;
	(hx * hx + hz * hz).sqrt()
}

fn mesh_radius(m: Option<&Rc<Mesh>>) -> f32 {
	let mut r = 0.0f32;
	if let Some(m) = m {
		for v in &m.vertices {
			r = r.max(v.x * v.x + v.y * v.y + v.z * v.z);
		}
	}
	r.sqrt()
}

/// A knock's sparks (and with damage, more and bits of car: FUN_00426880).
fn knock_fx(fx: &mut Effects, rc: &Racer, at: &[f32; 3], imp: f32, hurt: bool) {
	let lo = if rc.player { rc.damage_model.min_player } else { rc.damage_model.min_imp };
	if imp < lo / 3.0 {
		return;
	}
	for _ in 0..(if hurt { 4 } else { 1 }) {
		fx.sparks(at);
	}
	if hurt {
		fx.car_bits(at, rc.car.yaw + PI, imp, rc.car.pos[1]);
	}
}

/// The knock's sound (FUN_00427400), by its impulse against the car's threshold.
fn knock_sound(sound: &mut RaceSound, rc: &Racer, imp: f32, wall: bool, since_last: f32) {
	let (min, max) = if rc.player {
		(rc.damage_model.min_player, rc.damage_model.max_player)
	} else {
		(rc.damage_model.min_imp, rc.damage_model.max_imp)
	};
	let rnd = KNOCK_RND.get().wrapping_mul(1103515245).wrapping_add(12345);
	KNOCK_RND.set(rnd);
	let two = if (rnd >> 16) & 1 != 0 { "2" } else { "1" };
	// A knock within 60 ms of the last counts as nothing (0x427041), yet is heard.
	let imp = if since_last < 0.06 { 0.0 } else { imp };
	if rc.player && wall && imp < min / 3.0 && since_last < 0.3 {
		sound.effect("SCHUUR");
	}
	let how = if imp < min {
		"SOFT"
	} else if imp < min + (min + max) / 2.0 {
		"MID"
	} else {
		"HARD"
	};
	sound.effect_at(&format!("{how}_CAR_HIT{two}"), &rc.car.pos, &rc.car.vel);
}

/// A piece coming off (FUN_00425800).
fn break_sound(sound: &mut RaceSound, rnd: &mut u32, at: &[f32; 3], vel: &[f32; 3]) {
	const NAMES: [&str; 4] = ["DAMAGE_GLASS", "DAMAGE_DOP", "DAMAGE_GLASS2", "DAMAGE_METALBAR"];
	sound.effect_at(NAMES[(random(rnd) % 4) as usize], at, vel);
}

/// Whether a traffic car on drive node `node` honks at the player (FUN_004230d0,
/// FUN_00423210): the player on one of the three nodes next along from it and heading
/// against it (within 0x100 of half a turn of 0x1000), or on its own node and in front.
fn honks_at(drive: &[DriveNode], node: i32, car: &Car, (pos, yaw, at): ([f32; 3], f32, i32)) -> bool {
	if node < 0 || at < 0 {
		return false;
	}
	if at == node {
		return (pos[0] - car.pos[0]) * car.yaw.sin() + (pos[2] - car.pos[2]) * car.yaw.cos() > 0.0;
	}
	let next = |i: i32| drive.get(usize::try_from(i).ok()?).map(|d| d.next).filter(|&i| i >= 0);
	let turn = (car.yaw - yaw).rem_euclid(2.0 * PI);
	std::iter::successors(next(node), |&i| next(i)).take(3).any(|i| i == at) && (turn - PI).abs() < PI / 8.0
}

fn position_of(racers: &[Racer], who: usize, track: &Track) -> i32 {
	let me = &racers[who];
	let mut p = 1;
	for (i, o) in racers.iter().enumerate() {
		if i == who || !o.racing() {
			continue;
		}
		let ahead = if o.score() > me.score() {
			true
		} else if o.score() == me.score() {
			// Equal progress: the other counts as ahead unless it is behind me
			// along my chunk's way (FUN_00412130's dot test).
			let n = track.road.chunks.len() as i32;
			let c = ((me.car.chunk % n) + n) % n;
			let a = track.road_centre(c);
			let b = track.road_centre(c + 1);
			let dx = o.car.pos[0] - me.car.pos[0];
			let dz = o.car.pos[2] - me.car.pos[2];
			(b[0] - a[0]) * dx + (b[2] - a[2]) * dz >= 0.0
		} else {
			false
		};
		if ahead {
			p += 1;
		}
	}
	p
}

fn chasing(racers: &[Racer], who: usize) -> i32 {
	let mut k = 0;
	for c in racers {
		k += (c.police == Racer::CHASING && c.target == who) as i32;
	}
	k
}

/// The animated objects (type 12, 0x469c60): each steps through its anmtypes.ini
/// frames, so many ms each, over and over.
struct Animated {
	frames: Vec<(i32, i32)>,
	step: usize,
	elapsed: f32,
}

/// The objects that play a sample (type 1, 0x4535d0), from where they stand, all the while
/// the player is near.
struct Ambient {
	obj: usize,
	/// a sample, or "#n": sound.ini's type n
	file: String,
	voice: i32,
	/// a scripted object sounds from where it is (its index in the loose objects)
	moved: Option<usize>,
}

struct PathVehicle {
	path: usize,
	model: CarModel,
	mesh: Option<Rc<Mesh>>,
	rotor: Option<Rc<Mesh>>,
	tex: u32,
	rotor_tex: u32,
	sound: Option<&'static str>,
	voice: i32,
	active: bool,
	f: f32,
	/// How long the way takes it, s.
	time: f32,
	/// The helicopter's tail rotor.
	tail: Option<(Rc<Mesh>, u32)>,
}

/// The pick-ups (TrackObject type 25, "Bonus item", run by bonus.dso's CBonus events):
/// money, turbo oil, repairs, freezing the others, invulnerability, fast forward. Each
/// is taken by driving through it (the two models' radii, across the ground), then
/// shrinks away at once and comes back after a while (money never).
struct Bonus {
	obj: usize,
	mesh: Option<Rc<Mesh>>,
	tex: u32,
	radius: f32,
	state: i32,
	taken: f32,
}

impl Bonus {
	const WAITING: i32 = 0;
	const FADING: i32 = 1;
	const GONE: i32 = 2;

	/// Its size: pulsing while it waits (OnFramecall, only in that state: 0x451498), and
	/// taken, 0.6 times itself every frame (bonus.dso DoDefault_OnFadeout, 0x45153b).
	fn scale(&self, pulse: f32, clock: f32) -> f32 {
		let at = if self.state == Bonus::WAITING { clock } else { self.taken };
		let size = 1.0 + pulse * (PI * at).sin();
		if self.state == Bonus::WAITING { size } else { size * 0.6f32.powf((clock - self.taken) * ORIGINAL_FPS) }
	}
}

/// The time a frame counts for (Tmg_main.cpp FUN_004a6700, FUN_004a6800): the last four
/// frames' own times, newest first, weighted, and a tenth of a second at most: below 10 fps
/// the race runs in slow motion.
fn smooth_frame(times: &[f32; 4]) -> f32 {
	(times[0] * 0.5 + times[1] * 0.25 + times[2] * 0.125 + times[3] * 0.125).min(0.1)
}

/// The frame rate taken for what the original does once a frame. The original has no limit
/// of its own: it draws as fast as it can, a frame per refresh of the screen at most (its
/// Flip waits, 0x2c with DDFLIP_WAIT).
const ORIGINAL_FPS: f32 = 30.0;

struct BonusKind {
	anim: &'static str,
	/// language.ini
	text: i32,
	/// sound.ini
	sound: &'static str,
	/// seconds; < 0 never
	respawn: f32,
	money: i32,
	turbo: f32,
	repair: f32,
}

const BONUS_KINDS: [BonusKind; 10] = [
	BonusKind { anim: "pw_1pts", text: 59, sound: "PW_1PT", respawn: -1.0, money: 100, turbo: 0.0, repair: 0.0 },
	BonusKind { anim: "pw_5pts", text: 60, sound: "PW_5PTS", respawn: -1.0, money: 500, turbo: 0.0, repair: 0.0 },
	BonusKind { anim: "pw_10pts", text: 61, sound: "PW_10PTS", respawn: -1.0, money: 1000, turbo: 0.0, repair: 0.0 },
	BonusKind { anim: "pw_turbs", text: 64, sound: "PW_TURBS", respawn: 15.0, money: 0, turbo: 10.0, repair: 0.0 },
	BonusKind { anim: "pw_turbb", text: 65, sound: "PW_TURBB", respawn: 15.0, money: 0, turbo: 50.0, repair: 0.0 },
	BonusKind { anim: "pw_reps", text: 62, sound: "PW_REPS", respawn: 15.0, money: 0, turbo: 0.0, repair: 100.0 },
	BonusKind { anim: "pw_repb", text: 63, sound: "PW_REPB", respawn: 15.0, money: 0, turbo: 0.0, repair: 300.0 },
	BonusKind { anim: "pw_stop", text: 56, sound: "PW_FREEZ", respawn: 15.0, money: 0, turbo: 0.0, repair: 0.0 },
	BonusKind { anim: "pw_godm", text: 58, sound: "PW_INV", respawn: 5.0, money: 0, turbo: 0.0, repair: 0.0 },
	BonusKind { anim: "pw_fastf", text: 57, sound: "PW_FAST", respawn: 5.0, money: 0, turbo: 0.0, repair: 0.0 },
];

fn bonus_kind(anim: &str) -> Option<&'static BonusKind> {
	let a: Vec<char> = anim.chars().collect();
	BONUS_KINDS.iter().find(|k| {
		let n = k.anim.chars().count();
		a.len() >= n && equal_ci(&a[..n].iter().collect::<String>(), k.anim)
	})
}

/// The objects that set off the scenery's particles (tob_main.cpp), when the player's car
/// touches them (0x453480: the two models' radii, across the ground): leaves (24) and
/// birds (23) once each time it comes by, flying up from the car and from the birds'
/// place; mud (27) and water (26) thrown up by the rear wheels all the while it is on
/// them. A rubbish bin (19), a mailbox (20) and paper (22) burst when knocked (their
/// state machines, e.g. 0x4532b0: once for each knock, again after they came to rest).
struct SceneryTrigger {
	obj: usize,
	kind: i32,
	radius: f32,
	touching: bool,
}

/// The traffic lights (type 4, 0x454f70) all change together: red (frame 2) for 5 s,
/// green (0) for 5 s, orange (1) for 0.5 s.
const LIGHT_CYCLE: [(i32, f32); 3] = [(2, 5.0), (0, 5.0), (1, 0.5)];

fn getenv(name: &str) -> Option<String> {
	std::env::var(name).ok()
}

pub fn race_main(data_dir: &str, rcs: &Rc<NamedArchive>, opt: &RaceOptions, result: Option<&mut RaceResult>) -> i32 {
	let mut result = result;
	let mut track = Track::default();
	let mut err = track.load(data_dir, opt.stage, opt.league);
	if err.is_empty() && track.road.chunks.len() < 2 {
		err = "the stage has no road".to_string();
	}
	let track = track;
	// The field: five racers of the league (CAR_CFG.INI [league<n>] 0..5; the menu's
	// results show five, static.ini [TOURRACE] has five characters); the player drives
	// one of them, the computer the others.
	let mut racers: Vec<Racer> = Vec::new();
	const FIELD: i32 = 5;
	let mut gi = IniFile::default();
	let mut opp = IniFile::default();
	{
		let gp = find_file_ci(data_dir, "game.ini");
		if !gp.is_empty() {
			gi.load(&gp);
		}
		let op = find_file_ci(data_dir, "opponent.ini");
		if !op.is_empty() {
			opp.load(&op);
		}
	}
	let difficulty =
		(if opt.difficulty >= 0 { opt.difficulty } else { gi.get_int("OPTIONS", "Difficulty", 1) }).clamp(0, 2);
	let mut police_rules = PoliceRules::default();
	police_rules.load(data_dir, opt.stage, difficulty);
	// The speeds are a quarter of the ini's numbers, in m/s (Gm_ini.cpp).
	let mut catch_up =
		CatchUp { speed: 17.5, close: [5.0, 1.25], far: [12.5, 8.75], close_chunks: [15, 20], far_chunks: 40 };
	let mut steer_law: Option<SteerLaw> = None;
	{
		let mut inn = IniFile::default();
		let ip = find_file_ci(data_dir, "intel.ini");
		if !ip.is_empty() && inn.load(&ip) {
			let speed = |key: &str, def: i32| inn.get_int("GENERAL", key, def) as f32 * 0.25;
			catch_up.speed = speed("CatchUpSpeed", 70);
			catch_up.close = [speed("CatchUpCloseEasy", 20), speed("CatchUpCloseNormal", 5)];
			catch_up.far = [speed("CatchUpFarEasy", 50), speed("CatchUpFarNormal", 35)];
			catch_up.close_chunks[0] = inn.get_int("GENERAL", "CatchUpCloseChunkEasy", 15);
			catch_up.close_chunks[1] = inn.get_int("GENERAL", "CatchUpCloseChunkNormal", 20);
			catch_up.far_chunks = inn.get_int("GENERAL", "CatchUpFarChunk", 40);
			let sec = "STEERING BEHAVIOR";
			let law = SteerLaw {
				min: inn.get_float(sec, "MinAngle", 0.0) as f32,
				max: inn.get_float(sec, "MaxAngle", 0.0) as f32,
				factor: inn.get_float(sec, "SteerFactor", 0.0) as f32,
			};
			if law.max > 0.0 && law.factor > 0.0 {
				steer_law = Some(law);
			}
		}
	}
	// intel.ini [RACER PENALTIES]: AI racers' top speed and max RPM are scaled by
	// league (Car_main.cpp).
	let (mut speed_penalty, mut rpm_penalty) = ([90.0f32, 120.0, 200.0], [115.0f32, 80.0, 50.0]);
	{
		let mut inn = IniFile::default();
		let ip = find_file_ci(data_dir, "intel.ini");
		if !ip.is_empty() && inn.load(&ip) {
			let keys = ["Easy", "Normal", "Hard"];
			for i in 0..3 {
				speed_penalty[i] =
					inn.get_int("RACER PENALTIES", &format!("MaxSpeedPenalty{}", keys[i]), speed_penalty[i] as i32)
						as f32;
				rpm_penalty[i] =
					inn.get_int("RACER PENALTIES", &format!("MaxRPMPenalty{}", keys[i]), rpm_penalty[i] as i32) as f32;
			}
		}
	}
	// opponent.ini [Level <league>] DISTANCE01..: the most a racer may be ahead of the
	// one behind it, by place.
	let mut distances: Vec<i32> = Vec::new();
	{
		let sec = format!("Level {}", opt.league);
		for j in 0..10 {
			let v = opp.get_int(&sec, &format!("DISTANCE{}{}", j, j + 1), -1);
			if v < 0 {
				break;
			}
			distances.push(v);
		}
	}
	let mut supercop_cheat_far = 10;
	let mut supercop_cheat_put = 4;
	let mut supercop_cheat = true;
	let mut supercop_law = SupercopLaw {
		max_corner_speed: 100.0 / 3.6,
		risk: 1.0,
		stay_in_lane: 220.0,
		biases: [1, 1, 1],
		..Default::default()
	};
	{
		let mut bi = IniFile::default();
		let bp = find_file_ci(data_dir, "behavior.ini");
		if !bp.is_empty() && bi.load(&bp) {
			let b = bi.get_or(&format!("Track {} Behaviors", opt.stage), "Supercop0", "Default");
			let get = |k: &str, def: i32| bi.get_int(&b, k, bi.get_int("Default", k, def));
			supercop_cheat = get("Cheat", 1) != 0;
			supercop_cheat_far = get("CheatThreshHoldDistance", 10);
			supercop_cheat_put = get("CheatReplaceDistance", 4);
			supercop_law.max_corner_speed = get("MaxCornerSpeed", 100) as f32 / 3.6;
			supercop_law.acceleration = get("Acceleration", 0) as f32 * 0.01;
			supercop_law.risk = get("Risk", 100) as f32 * 0.01;
			supercop_law.patrol_speed = get("PatrolSpeed", 30) as f32 / 3.6;
			supercop_law.aggression = get("Aggression", 100) as f32 * 0.01;
			supercop_law.handbrake_bias = get("HandbrakeSlowDownBias", 70) as f32 * 0.01;
			supercop_law.overtake_bash = get("OvertakeBashFrequency", 80);
			supercop_law.megaphone = get("MegaphoneFrequency", 0);
			supercop_law.stay_in_lane = get("StayInLaneDistance", 220) as f32;
			let list = bi.get_or(&b, "BehaviorBiases", &bi.get_or("Default", "BehaviorBiases", "1,1,1"));
			for (to, v) in supercop_law.biases.iter_mut().zip(split_fields(&list, ',')) {
				*to = atoi(&v).max(0) as u32;
			}
		}
	}
	let luck = luck();
	let mut cop_rnd: u32 = 777 ^ luck;
	// Testing: A2_RIVALS=0 races alone.
	let mut rivals = if opt.opponents { FIELD - 1 } else { 0 };
	if let Some(rv) = getenv("A2_RIVALS") {
		rivals = atoi(&rv).clamp(0, FIELD - 1);
	}
	let mut i = 0;
	while err.is_empty() && i < FIELD && racers.len() as i32 <= rivals {
		let player = i == 0;
		let entry = if player {
			opt.car
		} else if i <= opt.car {
			i - 1
		} else {
			i
		};
		if player || entry != opt.car {
			let mut rc = Racer { player, entry, ..Default::default() };
			err = rc.car.spec.load(
				data_dir,
				&format!("league{}", opt.league),
				entry,
				if player { opt.motor } else { 0 },
				if player { opt.gearbox } else { 0 },
				if player { opt.tyres } else { 0 },
				if player { opt.abs } else { 0 },
			);
			if !player {
				rc.manners = manners(&opp, racers.len() as i32 - 1, opt.league, opt.stage);
			}
			rc.ai.corner = if player { 1.0 / 19.0 } else { rc.manners.corner };
			if !player {
				let li = opt.league.clamp(0, 2) as usize;
				rc.car.spec.top_speed *= speed_penalty[li] / 100.0;
				rc.car.spec.max_rpm *= rpm_penalty[li] / 100.0;
			}
			racers.push(rc);
		}
		i += 1;
	}
	if !err.is_empty() {
		eprintln!("race: {}", err);
		return 1;
	}
	// The racers live at the front of the list; traffic comes and goes behind them.
	// Room for 64 more, as the original reserves.
	let racers_capacity = racers.len() + 64;
	racers.reserve(64);
	let mut autopilot = opt.autopilot;
	if let Some(ap) = getenv("A2_AUTOPILOT") {
		autopilot = autopilot || (!ap.is_empty() && !ap.starts_with('0'));
	}
	// Testing: A2_AUTOPILOT=<seconds> (over 1) lets go of the car after that long.
	let autopilot_until = match getenv("A2_AUTOPILOT") {
		Some(ap) if atof(&ap) > 1.0 => atof(&ap) as f32,
		_ => 1e30,
	};
	{
		let me = &racers[0];
		println!(
			"race: stage {} ({}), car {} ({}): {:.0} kg, top speed {:.0} km/h, {} gears; {} rivals",
			opt.stage,
			track.info.name,
			me.car.spec.name,
			me.car.spec.animation,
			me.car.spec.mass,
			me.car.spec.top_speed,
			me.car.spec.gear_count,
			racers.len() - 1
		);
	}
	let mut world = CollisionWorld::default();
	world.build(&track.road);
	let textures = TextureManager::new(rcs.clone());
	let mut meshes = MeshCache::new(rcs.clone());
	// The objects with unmovable physics (tob_main.cpp FUN_004541c0: types 5 collision
	// physics, 14 and 15 with collision, 17 cached with collision) are solid.
	for o in &track.objects {
		if o.r#type != 5 && o.r#type != 14 && o.r#type != 15 && o.r#type != 17 {
			continue;
		}
		if let Some(f) = track.animation(&o.animation)
			&& !f.is_empty()
			&& let Some(m) = meshes.get(&f[0].mesh)
		{
			world.add_mesh(&m, &o.pos, &o.rot, o.chunk);
		}
	}
	let mut loose = LooseObjects::default();
	loose.build(&track, &mut meshes, &textures, data_dir);
	loose.add_unmovable(&mut world, &track);
	let mut animated: BTreeMap<usize, Animated> = BTreeMap::new();
	let mut light_step = 0usize;
	let mut lights_red;
	let mut light_time = 0.0f32;
	let mut ambients: Vec<Ambient> = Vec::new();
	// Objects of type 1 sound as the sound.ini type whose number their flags are (0x454170).
	for (oi, o) in track.objects.iter().enumerate() {
		if o.r#type == 1 {
			ambients.push(Ambient { obj: oi, file: format!("#{}", o.flags), voice: 0, moved: None });
		}
	}
	for (li, l) in loose.list.iter().enumerate() {
		if !l.sound3d.is_empty() && l.sound3d_loops {
			ambients.push(Ambient { obj: l.obj, file: l.sound3d.clone(), voice: 0, moved: Some(li) });
		}
	}
	for (oi, o) in track.objects.iter().enumerate() {
		if o.r#type == 12
			&& let Some(t) = track.anim_type(&o.animation)
			&& !t.frames.is_empty()
		{
			animated.insert(oi, Animated { frames: t.frames.clone(), step: 0, elapsed: 0.0 });
		}
	}
	let mut r = Renderer::new(&textures);
	let mut hud = Hud::default();
	hud.load(data_dir, opt.car, &track, &mut meshes, &textures);
	// Ovl_WaitScreen.cpp, gfx_pbar.cpp: while the stage loads, its picture (Raser.ini
	// [wait_hi]) with the progress bar (its frames 0..10, [progress]). The port loads the
	// objects' models and textures here, so the race starts without a hitch.
	{
		let mut rs = IniFile::default();
		let rp = find_file_ci(data_dir, "Raser.ini");
		let mut wait_tex = 0u32;
		if !rp.is_empty() && rs.load(&rp) {
			wait_tex = textures.get(&rs.get("wait_hi", &opt.stage.to_string()));
		}
		let show_wait = |step: i32| {
			let mut ignored = SysInput::default();
			sys_poll(&mut ignored);
			if sys_gl_begin_frame().is_none() {
				return;
			}
			hud.overlay.begin_flat();
			if wait_tex != 0 {
				r.bind(wait_tex);
				glDisable(GL_ALPHA_TEST);
				glColor4f(1.0, 1.0, 1.0, 1.0);
				glBegin(GL_QUADS);
				glTexCoord2f(0.0, 0.0);
				glVertex2f(0.0, 0.0);
				glTexCoord2f(1.0, 0.0);
				glVertex2f(640.0, 0.0);
				glTexCoord2f(1.0, 1.0);
				glVertex2f(640.0, 480.0);
				glTexCoord2f(0.0, 1.0);
				glVertex2f(0.0, 480.0);
				glEnd();
			}
			hud.overlay.element(&r, "OVL_PROGRESS_BAR", 0.0, 1.0, 1.0, step.clamp(0, 10) as usize);
			sys_gl_end_frame();
		};
		show_wait(0);
		let total = track.objects.len();
		let mut done = 0usize;
		let mut shown = 0;
		for o in &track.objects {
			if let Some(f) = track.animation(&o.animation) {
				for af in f {
					meshes.get(&af.mesh);
					textures.get(&af.texture);
				}
			}
			done += 1;
			let step = 1 + (9 * done / total.max(1)) as i32;
			if step != shown {
				shown = step;
				show_wait(shown);
			}
		}
		show_wait(10);
	}
	let mut comm = Communicator::default();
	let comm_on = comm.load(data_dir);
	hud.flag_on = gi.get_int("GFX OPTIONS", "finish_flag", 1) != 0;
	CAR_WINDOWS_ON.set(gi.get_int("GFX OPTIONS", "alpha_blending", 1) != 0);
	CAR_REFLECT_TEX.set(0);
	if let Some(f) = track.animation("car_reflect")
		&& !f.is_empty()
	{
		CAR_REFLECT_TEX.set(textures.get(&f[0].texture));
	}
	let overlay_off = gi.get_int("GFX OPTIONS", "disable_overlay", 0) != 0;
	let mut overlay_detail = gi.get_int("GFX OPTIONS", "overlay_detail", 3);
	hud.shown = !overlay_off && overlay_detail > 0;
	let mut i = 0;
	while gi.has("Portraits", &i.to_string()) {
		hud.face_names.push(gi.get("Portraits", &i.to_string()));
		i += 1;
	}
	let road_tex: [u32; 4] = [
		textures.get(&track.info.road_texture),
		textures.get(&track.info.grass_texture),
		textures.get(&track.info.grass2_texture),
		textures.get(&track.info.rail_texture),
	];
	let sky: Option<&Vec<AnimFrame>> = track.animation("sky");
	for rc in racers.iter_mut() {
		rc.model = load_model(&track, &mut meshes, &textures, &rc.car.spec.animation);
		rc.car.spec.hull = rc.model.hull();
		rc.car.spec.bumpers = rc.model.bumpers();
		rc.car.spec.corners = rc.model.corners();
	}
	let mut traffic = TrafficPlan::default();
	if gi.get_int("OPTIONS", "Traffic", 1) != 0 {
		traffic.load(data_dir, opt.stage);
	}
	// Testing: A2_TRAFFIC=0 turns it off.
	if let Some(tf) = getenv("A2_TRAFFIC")
		&& tf.starts_with('0')
	{
		traffic.kinds.clear();
	}
	let mut models: BTreeMap<String, CarModel> = BTreeMap::new();
	for k in &traffic.kinds {
		let m = load_model(&track, &mut meshes, &textures, &k.spec.animation);
		models.insert(k.spec.animation.clone(), m);
	}
	let mut rnd: u32 = 12345 ^ luck;
	let mut keys = Keys::default();
	keys.load(data_dir);
	{
		let key_fields: [&mut i32; 7] = [
			&mut keys.up,
			&mut keys.down,
			&mut keys.left,
			&mut keys.right,
			&mut keys.turbo,
			&mut keys.handbrake,
			&mut keys.horn,
		];
		for (k, field) in key_fields.into_iter().enumerate() {
			if opt.keys[k] > 0 {
				*field = opt.keys[k];
			}
		}
	}
	let mut sound = RaceSound::default();
	{
		// The car's type (0x44c40b, 0x41aa80).
		let set = racers[0].car.spec.r#type;
		sound.load(data_dir, rcs, set);
		let places: Vec<i32> = track.road.chunks.iter().flat_map(|c| [c.a, c.b]).map(|t| t - 48).collect();
		let places: Vec<i32> = (0..10).filter(|p| places.contains(p)).collect();
		sound.load_radio(set, opt.stage, &places, sys_ticks() as u32);
		sound.load_taunts(opt.car, rivals, sys_ticks() as u32);
	}
	sound.volumes(opt.music_volume, opt.sfx_volume, opt.police_volume);
	let tune = sound.start_music(opt.last_tune);
	let mut said_finish = false;
	let mut said_engines = false;
	let mut slip_voice = 0;
	let mut laps = if opt.laps > 0 { opt.laps } else { gi.get_int("OPTIONS", "Nrlaps", 2) };
	// Testing: A2_LAPS=<n> overrides the number of laps.
	if let Some(lp) = getenv("A2_LAPS") {
		laps = atoi(&lp).max(1);
	}

	// Each drive map node's chunk and whether its lane runs the race's way.
	let mut node_chunk: Vec<i32> = vec![0; track.drive.len()];
	let mut node_with_v: Vec<bool> = vec![false; track.drive.len()];
	for i in 0..track.drive.len() {
		let dn = &track.drive[i];
		node_chunk[i] = world.nearest_chunk(dn.pos[0], dn.pos[2], -1);
		let c = node_chunk[i];
		let a = track.road_centre(c);
		let b = track.road_centre(c + 1);
		let nx = if dn.next >= 0 && dn.next < track.drive.len() as i32 { dn.next } else { i as i32 };
		let q = &track.drive[nx as usize].pos;
		node_with_v[i] = (q[0] - dn.pos[0]) * (b[0] - a[0]) + (q[2] - dn.pos[2]) * (b[2] - a[2]) > 0.0;
	}
	let node_with = Rc::new(node_with_v);
	// The grid: two by two behind the start line, which the race crosses towards higher
	// chunks; the player starts last.
	let start_line = track.find_trigger(13).max(0);
	let mut start = start_line;
	// Testing: A2_START=<chunk> starts elsewhere on the road.
	if let Some(st) = getenv("A2_START") {
		start = atoi(&st) + 2;
	}
	let n = track.road.chunks.len() as i32;
	let count = racers.len();
	for i in 0..count {
		racers[i].ai.race_lanes = Some(node_with.clone());
		let slot = count - 1 - i; // player (0) in the last slot
		let row = slot as i32 / 2;
		let grid_chunk = ((start - 2 - row * 2) % n + n) % n;
		// On the lanes that run the race's way (the drive map's), two side by side; a
		// stage without them puts the cars either side of the road's middle.
		let mut lanes: Vec<usize> = Vec::new();
		for k2 in 0..track.drive.len() {
			if node_chunk[k2] == grid_chunk && node_with[k2] && track.drive[k2].next >= 0 {
				lanes.push(k2);
			}
		}
		if lanes.len() >= 2 {
			// Across the road, from left to right.
			let c0 = track.road_centre(grid_chunk);
			let c1 = track.road_centre(grid_chunk + 1);
			let dx = c1[0] - c0[0];
			let dz = c1[2] - c0[2];
			let across = |k2: usize| {
				let p = &track.drive[k2].pos;
				(p[0] - c0[0]) * dz - (p[2] - c0[2]) * dx
			};
			lanes.sort_by(|&a2, &b2| across(a2).partial_cmp(&across(b2)).unwrap_or(std::cmp::Ordering::Equal));
			// The two lanes in the middle of the carriageway.
			let m = (lanes.len() - 2) / 2;
			let dn = &track.drive[lanes[m + slot % 2]];
			let q = &track.drive[dn.next as usize].pos;
			racers[i].car.place_at(&world, &dn.pos, (q[0] - dn.pos[0]).atan2(q[2] - dn.pos[2]));
		} else {
			racers[i].car.place(&world, &track, grid_chunk, if slot % 2 != 0 { 22.0 } else { -22.0 });
		}
		let chunk = racers[i].car.chunk;
		racers[i].rules.begin(
			n,
			start_line,
			track.find_trigger(14),
			track.find_trigger(15),
			laps,
			track.info.city,
			chunk,
		);
		let safe = Safe { pos: racers[i].car.pos, yaw: racers[i].car.yaw, time: 0.0 };
		racers[i].safe.push(safe);
	}
	let triggers: Vec<[i32; 2]> = track.road.chunks.iter().map(|c| [c.a, c.b]).collect();
	// FUN_004133b0: the zone each racer starts in.
	for rc in racers.iter_mut() {
		rc.zone_limit = police_rules.zone_limit(zone_at(&triggers, rc.car.chunk, false)).unwrap_or(0.0);
	}
	let field_size = racers.len() as i32;
	let mut damage_table = DamageTable::default();
	damage_table.load(data_dir);
	// The police cars by the road (game.ini [OPTIONS] Police; A2_POLICE=0 for testing):
	// CAR_CFG.INI [traffic] has a car for each police animation.
	let mut police_on = gi.get_int("OPTIONS", "Police", 1) != 0;
	if let Some(pe) = getenv("A2_POLICE") {
		police_on = police_on && !pe.starts_with('0');
	}
	let mut radar_traps: Vec<usize> = Vec::new();
	for (oi, o) in track.objects.iter().enumerate() {
		if !police_on {
			break;
		}
		if o.r#type == 7 {
			radar_traps.push(oi);
		}
		if o.r#type != 9 && o.r#type != 28 {
			continue;
		}
		let mut cfg = IniFile::default();
		let cp = find_file_ci(data_dir, "CAR_CFG.INI");
		let mut entry = -1;
		if !cp.is_empty() && cfg.load(&cp) {
			let mut i = 0;
			while i < cfg.get_int("traffic", "Count", 0) && entry < 0 {
				let f = split_fields(&cfg.get("traffic", &i.to_string()), ',');
				if f.len() > 1 && equal_ci(&f[1], &o.animation) {
					entry = i;
				}
				i += 1;
			}
		}
		let mut cop = Racer::default();
		if entry < 0 || !cop.car.spec.load(data_dir, "traffic", entry, 0, 0, 0, 0).is_empty() {
			continue;
		}
		cop.police = Racer::WAITING;
		cop.supercop = o.r#type == 28;
		cop.ai.race_lanes = Some(node_with.clone());
		cop.model = load_model(&track, &mut meshes, &textures, &cop.car.spec.animation);
		cop.car.spec.hull = cop.model.hull();
		cop.car.spec.bumpers = cop.model.bumpers();
		cop.car.spec.corners = cop.model.corners();
		cop.car.place_at(&world, &o.pos, o.rot[1] * PI / 180.0);
		cop.rules.phase = RaceRules::RACING;
		racers.push(cop);
	}
	// The paths (etappe<n>.pth): police cars pulling out (CAR_CFG.INI [traffic] COP0 for
	// PCOP, COP1 for GPCOP), and the vehicles that go by (game/paths.rs).
	let paths: Vec<Path> = load_paths(data_dir, &track.info.file);
	for (pi, pa) in paths.iter().enumerate() {
		if !police_on || !pa.police() || pa.points.is_empty() {
			continue;
		}
		let entry = CarSpec::find(data_dir, "traffic", if pa.r#type >= Path::GPCOP_DEADEND { "COP1" } else { "COP0" });
		let mut cop = Racer::default();
		if entry < 0 || !cop.car.spec.load(data_dir, "traffic", entry, 0, 0, 0, 0).is_empty() {
			continue;
		}
		cop.police = Racer::WAITING;
		cop.model = load_model(&track, &mut meshes, &textures, &cop.car.spec.animation);
		cop.car.spec.hull = cop.model.hull();
		cop.car.spec.bumpers = cop.model.bumpers();
		cop.car.spec.corners = cop.model.corners();
		cop.path = Some(pi);
		cop.ai.race_lanes = Some(node_with.clone());
		// FUN_00413520: it sets off for the second point.
		cop.ai.path = Some((Rc::new(pa.points.iter().map(|p| [p.x, p.y, p.z]).collect()), 1, pa.speed));
		let (p0, yaw0) = pa.at(0.0);
		cop.car.place_at(&world, &p0, yaw0);
		cop.hidden = true;
		cop.rules.phase = RaceRules::RACING;
		racers.push(cop);
	}
	let mut vehicles: Vec<PathVehicle> = Vec::new();
	for (pi, pa) in paths.iter().enumerate() {
		let mut v = PathVehicle {
			path: pi,
			model: CarModel::default(),
			mesh: None,
			rotor: None,
			tex: 0,
			rotor_tex: 0,
			sound: None,
			voice: 0,
			active: false,
			f: 0.0,
			time: pa.time,
			tail: None,
		};
		let anim: Option<&str> = match pa.r#type {
			Path::BOAT => Some("e00_rond"),
			Path::TRAIN => {
				v.sound = Some("TRAIN");
				Some("C_TREIN")
			}
			Path::HELICOPTER => {
				v.sound = Some("HELI"); // 0x463be3
				Some("C_HELI")
			}
			Path::PLANE => {
				v.sound = Some("PLANE");
				Some("a_VLIEGT")
			}
			Path::RANDOM_TRAFFIC => {
				v.sound = Some("HOOG4"); // pth_trfc.cpp
				None
			}
			_ => continue,
		};
		if let Some(anim) = anim {
			let Some(f) = track.animation(anim) else { continue };
			if f.is_empty() {
				continue;
			}
			v.mesh = meshes.get(&f[0].mesh);
			v.tex = textures.get(&f[0].texture);
			if pa.r#type == Path::HELICOPTER
				&& let Some(rf) = track.animation("C_LBLADE")
				&& !rf.is_empty()
			{
				v.rotor = meshes.get(&rf[0].mesh);
				v.rotor_tex = textures.get(&rf[0].texture);
			}
			if pa.r#type == Path::HELICOPTER
				&& let Some(f) = track.animation("C_SBLADE").and_then(|a| a.first())
			{
				v.tail = meshes.get(&f.mesh).map(|m| (m, textures.get(&f.texture)));
			}
		}
		vehicles.push(v);
	}
	// The last lap each path ran in; the roads traffic leaves by, the side of the road each
	// is on (FUN_004151f0) and whether a car is on it.
	let mut path_ran: Vec<i32> = vec![0; paths.len()];
	let mut path_chunk = -1;
	let exits: Vec<(usize, bool)> = paths
		.iter()
		.enumerate()
		.filter(|(_, pa)| {
			(pa.r#type == Path::EXIT_TRAFFIC || pa.r#type == Path::EXIT_TRAFFIC_ALWAYS)
				&& pa.start != 0
				&& !pa.points.is_empty()
		})
		.map(|(pi, pa)| {
			let (p, _) = pa.at(0.0);
			let nearest = |with: bool| {
				(0..track.drive.len())
					.filter(|&i| node_chunk[i] == pa.start && node_with[i] == with)
					.map(|i| {
						let q = &track.drive[i].pos;
						(q[0] - p[0]) * (q[0] - p[0]) + (q[2] - p[2]) * (q[2] - p[2])
					})
					.fold(f32::MAX, f32::min)
			};
			(pi, nearest(true) < nearest(false))
		})
		.collect();
	let mut bonuses: Vec<Bonus> = Vec::new();
	for (oi, o) in track.objects.iter().enumerate() {
		if o.r#type != 25 {
			continue;
		}
		let mut b = Bonus { obj: oi, mesh: None, tex: 0, radius: 10.0, state: Bonus::WAITING, taken: 0.0 };
		if let Some(frames) = track.animation(&o.animation)
			&& !frames.is_empty()
		{
			b.mesh = meshes.get(&frames[0].mesh);
			b.tex = textures.get(&frames[0].texture);
		}
		if let Some(m) = &b.mesh {
			b.radius = mesh_radius_xz(m);
		}
		bonuses.push(b);
	}
	for rc in racers.iter_mut() {
		rc.damage_model = damage_table.get(&rc.car.spec.damage_set);
		if rc.model.frames.len() > 5 {
			set_phase(rc, 0, &damage_table, &track, &mut meshes, &textures);
		}
	}
	// Testing: A2_DAMAGE=<n> starts the player's car damaged.
	if let Some(dm) = getenv("A2_DAMAGE") {
		racers[0].damage = (atof(&dm) as f32).clamp(0.0, 1098.0);
	}
	let mut debris: Vec<Debris> = Vec::new();
	// The effects (game.ini [GFX OPTIONS]).
	let mut fx = Effects::default();
	fx.particles = gi.get_int("GFX OPTIONS", "particles", 1) != 0;
	fx.clouds = gi.get_int("GFX OPTIONS", "clouds", 1) != 0;
	fx.skidmarks = gi.get_int("GFX OPTIONS", "skidmarks", 1) != 0;
	fx.fade_skidmarks = gi.get_int("GFX OPTIONS", "fade_skmarks", 1) != 0;
	fx.sfx_tex = textures.get("s_sfx.pcx");
	let shadow_tex = textures.get("s_shadow.pcx");
	// game.ini [GFX OPTIONS] alpha_blending: off, no blended shadows.
	let visible = gi.get_int("OPTIONS", "visiblechunks", camera::VISIBLE_CHUNKS).max(camera::VISIBLE_LEAST);
	// game.ini [OPTIONS] fog, off as shipped: on, every other race has it (FUN_0043d3c0).
	let fog = gi.get_int("OPTIONS", "fog", 0) != 0 && random(&mut rnd) & 1 != 0;
	let alpha_on = gi.get_int("GFX OPTIONS", "alpha_blending", 1) != 0;
	fx.smoke_tex = textures.get("L1RACER3.PCX");
	if let Some(f) = track.animation("Par_Damage") {
		for af in f {
			fx.bits.push(meshes.get(&af.mesh));
		}
	}
	{
		const ANIMS: [&str; Effects::SCENERY_KINDS as usize] = [
			"par_Leaf",
			"par_Bird",
			"par_mail",
			"par_trash",
			"par_paper",
			"par_dirt",
			"par_dirtpieces",
			"par_water",
			"par_waterdrops",
		];
		for k in 0..Effects::SCENERY_KINDS as usize {
			if let Some(f) = track.animation(ANIMS[k]) {
				for af in f {
					fx.scenery_meshes[k].push(meshes.get(&af.mesh));
				}
			}
		}
	}
	let mut scenery_triggers: Vec<SceneryTrigger> = Vec::new();
	for (oi, o) in track.objects.iter().enumerate() {
		let kind = match o.r#type {
			23 => Effects::BIRDS,
			24 => Effects::LEAVES,
			26 => Effects::WATER,
			27 => Effects::MUD,
			_ => continue,
		};
		let f = track.animation(&o.animation);
		let radius = match f {
			Some(f) if !f.is_empty() => mesh_radius(meshes.get(&f[0].mesh).as_ref()),
			_ => 10.0,
		};
		scenery_triggers.push(SceneryTrigger { obj: oi, kind, radius, touching: false });
	}
	let car_radius = mesh_radius(racers[0].model.body.as_ref());
	let mut tyre_clock = 0.0f32;
	let mut beacon: Option<Rc<Mesh>> = None;
	let mut beacon_tex = 0u32;
	if let Some(f) = track.animation("coplights")
		&& !f.is_empty()
	{
		beacon = meshes.get(&f[0].mesh);
		beacon_tex = textures.get(&f[0].texture);
	}
	let mut invulnerable_left = 0.0f32;
	let mut cheat_invincible = false;
	// init_etappe_timer; 0x457da0 at a TIME_CHECK (trigger 45).
	let mut time_limit = 0.0f32;
	let mut checkpoint_time = 0.0f32;
	// Testing: A2_CHECKPOINT_SPEED=<ms> gives --race the chase's clock.
	let mut checkpoint_speed = opt.checkpoint_speed;
	if checkpoint_speed <= 0
		&& let Some(cs) = getenv("A2_CHECKPOINT_SPEED")
	{
		checkpoint_speed = atoi(&cs);
	}
	if checkpoint_speed > 0 {
		let value = gi.get_int("PLAYER", "checkpoint_value", 1000).max(1);
		checkpoint_time = value as f32 * checkpoint_speed as f32 / 1000.0;
		time_limit = checkpoint_time;
	}
	let mut ticked = -1;
	let mut money = opt.money.max(0);
	let mut turbo = opt.turbo.clamp(0.0, 100.0);
	let mut turbo_on = false;
	let mut turbo_heard = false;
	let mut turbo_tick = 0.1f32;
	// The steering keys' actions, left and right.
	let mut steer_keys = [0.0f32; 2];
	let mut pedals = [0.0f32; 2];
	let mut freeze_left = 0.0f32;
	let mut fast_left = 0.0f32;
	// The three timers' lengths (0x451640, 0x4516d0, 0x451760): another pick-up while one
	// runs starts it again with its seconds added to the length.
	let (mut invulnerable_len, mut freeze_len, mut fast_len) = (0.0f32, 0.0f32, 0.0f32);
	let restart = |len: &mut f32, left: f32, add: f32| -> f32 {
		*len = if left > 0.0 { *len + add } else { add };
		*len
	};
	let mut fov = camera::FOV;
	let mut fov_target = camera::FOV;
	let mut place = 0;
	// ev_flits.cpp: the road's triggers of type 1 are what flashes (0x457880), over the
	// limit of the last zone the player drove into, 70 at the start (0x457820).
	let mut flits_triggers = triggers.clone();
	let mut flits_limit = 70;
	let mut flits_chunk = racers[0].car.chunk;
	let mut trap_down: Vec<bool> = vec![false; radar_traps.len()];
	let mut laps_seen = 0usize;
	let mut lap_record = opt.record_lap;
	let mut pad_turbo;
	let mut reset_at: Option<u32> = None;
	let reset_wait = gi.get_int("PLAYER", "RESETWAITTIME", 10) as f32;
	let mut comm_chunk = -1;
	let mut cam = {
		let car = &racers[0].car;
		let (right, up, fwd) = car.axes();
		camera::Follow::new(&camera::Subject { pos: car.pos, right, up, fwd, vel: car.vel }, opt.car)
	};
	sound.listen(&cam.eye, &racers[0].car.pos);
	// 0 chase, 1 driver, 2 and 3 beside and in front of the car (looking at it), 4 the
	// original's view from the front, 5 its high one straight behind the car.
	let mut camera = 0;
	// 0x43ab70: at the finish the camera stands 40 over the chunk three ahead.
	let mut finish_eye: Option<[f32; 3]> = None;
	let mut last = sys_ticks();
	let mut acc = 0.0f32;
	let mut frame_times = [0.1f32; 4];
	// Testing: A2_TRACE=1 prints the car's state every second.
	let trace_env = getenv("A2_TRACE");
	let trace = trace_env.as_deref().is_some_and(|t| !t.is_empty() && !t.starts_with('0'));
	let mut clock = 0.0f32;
	let mut next_trace = 1.0f32;
	// How long the camera has gone round the car at the end, s.
	let mut orbit = 0.0f32;
	let race_limit = getenv("A2_RACE_LIMIT").map_or(0.0, |s| atof(&s) as f32);
	// Testing: A2_FAST=<n> races as fast as the machine can, in frames of 13 to 20 ms by
	// the race's own clock, drawing one in 60. n picks which: the same n, the same race.
	let mut fast = getenv("A2_FAST").map(|s| atoi(&s) as u32).filter(|&n| n > 0);
	let mut undrawn = 0;
	for rc in &mut racers {
		rc.ai.seed(luck);
	}
	comm.seed(luck);
	let mut inp = SysInput::default();
	while !sys_quit_requested() {
		sys_poll(&mut inp);
		let key = inp.key;
		let is_key = |c: char| key == c as i32;
		let phase0 = racers[0].rules.phase;
		// Gm_main.cpp: Esc asks whether to stop (J/Y yes, N no), P pauses until a key.
		if hud.requestor == 2 {
			if is_key('j') || is_key('J') || is_key('y') || is_key('Y') {
				break;
			}
			if is_key('n') || is_key('N') || key == KEY_ESCAPE {
				hud.requestor = 0;
			}
			inp.key = KEY_NONE;
		} else if hud.requestor == 1 {
			if key != KEY_NONE {
				hud.requestor = 0;
			}
			inp.key = KEY_NONE;
		} else if key == KEY_ESCAPE && (phase0 == RaceRules::RACING || phase0 == RaceRules::COUNTDOWN) {
			hud.requestor = 2;
			inp.key = KEY_NONE;
		} else if (is_key('p') || is_key('P')) && (phase0 == RaceRules::RACING || phase0 == RaceRules::COUNTDOWN) {
			hud.requestor = 1;
			inp.key = KEY_NONE;
		}
		let is_key = |c: char| inp.key == c as i32;
		// Gm_main.cpp FUN_0044cf90: Enter puts the car back on the road, at most once in 5 s
		// (FUN_0040e5a0).
		if inp.key == KEY_ENTER
			&& phase0 == RaceRules::RACING
			&& reset_at.is_none_or(|at| sys_ticks().wrapping_sub(at) > 5000)
		{
			reset_at = Some(sys_ticks());
			let busy = nodes_taken(&racers);
			racers[0].respawn(&world, clock, &track, &busy);
			hud.say(TXT_RESET_DONE, "");
		}
		// ... and the cheats: Ctrl + Space with T, on a highway, 100 s on the clock (EXTRA
		// TIJD); with I, invincible from then on.
		if keyispressed(17) && keyispressed(32) && (is_key('t') || is_key('T')) && !track.info.city {
			if time_limit > 0.0 {
				time_limit = racers[0].rules.time + 100.0;
			}
			hud.say(TXT_EXTRA_TIME, "EXTRA TIJD");
			inp.key = KEY_NONE;
		}
		let is_key = |c: char| inp.key == c as i32;
		if keyispressed(17) && keyispressed(32) && (is_key('i') || is_key('I')) {
			cheat_invincible = true;
			hud.say(TXT_INVINCIBLE, "INVINCIBLE");
			inp.key = KEY_NONE;
		}
		let is_key = |c: char| inp.key == c as i32;
		if is_key('c') || is_key('C') {
			camera = (camera + 1) % 4;
		}
		// FUN_00438670's keys: 1 the car's own view (mode [PLAYER] CAR + 5), 2 high behind,
		// 4 the driver's, 6 to 0 modes 6 to 10; 3 (below) looks back while held; 5 is not
		// read. Only while driving, not at the lights. C is the port's.
		let is_key = |c: char| phase0 == RaceRules::RACING && is_key(c);
		if is_key('1') {
			camera = 0;
		} else if is_key('2') {
			camera = 5;
		} else if is_key('4') {
			camera = 1;
		}
		for (key, mode) in [('6', 6), ('7', 7), ('8', 8), ('9', 9), ('0', 10)] {
			if is_key(key) {
				camera = mode;
			}
		}
		let is_key = |c: char| inp.key == c as i32;
		if is_key('d') || is_key('D') {
			overlay_detail += 1;
			if overlay_detail > 1 {
				overlay_detail = 0;
			}
		}
		hud.shown = !overlay_off && overlay_detail > 0;
		if autopilot && clock > autopilot_until {
			autopilot = false;
		}
		let now = sys_ticks();
		frame_times.rotate_right(1);
		frame_times[0] = now.wrapping_sub(last) as f32 / 1000.0;
		if let Some(rnd) = &mut fast {
			frame_times[0] = 0.013 + (random(rnd) % 71) as f32 * 0.0001;
		}
		let mut frame_dt = smooth_frame(&frame_times);
		if hud.requestor == 0 {
			hud.game_text_age += frame_dt;
		}
		if hud.requestor != 0 {
			frame_dt = 0.0;
		}
		acc += frame_dt;
		last = now;
		{
			let me = &mut racers[0];
			let rules = &mut me.rules;
			// FUN_0044c950: wrecked, the race is over.
			if me.damage >= 1099.0 && rules.phase == RaceRules::RACING {
				rules.phase = RaceRules::TOTAL_LOSS;
				rules.finished_at = 0.0;
			}
			// A chase has to be finished in time; FUN_0044c8c0 ticks its last five seconds.
			if time_limit > 0.0 && rules.phase == RaceRules::RACING {
				let left = (time_limit - rules.time) as i32;
				if left < 6 && left != ticked && rules.time < time_limit {
					ticked = left;
					sound.effect("TIME_TICK");
				}
			}
			if time_limit > 0.0 && rules.time > time_limit && rules.phase == RaceRules::RACING {
				rules.phase = RaceRules::TIME_UP;
				rules.finished_at = 0.0;
			}
			// Testing: A2_RACE_LIMIT=<seconds> ends the race there as if finished.
			if race_limit > 0.0 && clock > race_limit && rules.phase == RaceRules::RACING {
				rules.phase = RaceRules::FINISHED;
				rules.finished_at = 14.0;
			}
			// "DRUK 'SPATIE' OM VERDER TE GAAN": the race stays until a key (0x43ac80, 0x43bd60).
			let wait = match rules.phase {
				RaceRules::FINISHED => Some(END_WAIT_FINISH),
				RaceRules::TIME_UP | RaceRules::TOTAL_LOSS => Some(END_WAIT_LOST),
				_ => None,
			};
			if let Some(wait) = wait
				&& rules.finished_at >= wait
				&& (matches!(inp.key, KEY_ESCAPE | KEY_SPACE | KEY_ENTER)
					// Testing: a run without a driver ends by itself.
					|| ((autopilot || race_limit > 0.0) && rules.finished_at > 15.0))
			{
				break;
			}

			// The engines starting with the countdown (0x43c380: START_ENGINES; car_snd.ini
			// Start). Nothing else sounds at the lights.
			if rules.phase == RaceRules::COUNTDOWN && !said_engines {
				said_engines = true;
				sound.effect("START_ENGINES");
				sound.start_engine();
			}
			if rules.phase == RaceRules::FINISHED && !said_finish {
				sound.effect("FINISH_JUICHEN");
				said_finish = true;
			}
		}

		let mut player_in = CarInput {
			steer: (if keyispressed(keys.right) { 1.0 } else { 0.0 })
				- (if keyispressed(keys.left) { 1.0 } else { 0.0 }),
			throttle: if keyispressed(keys.up) { 1.0 } else { 0.0 },
			brake: if keyispressed(keys.down) { 1.0 } else { 0.0 },
			handbrake: keyispressed(keys.handbrake),
			..Default::default()
		};
		let mut horn_now = keyispressed(keys.horn);
		// input.cpp FUN_0046f530: a joystick or joypad steers as far as it is pushed, its
		// pedals all or nothing. FUN_0046f960: a wheel's steering is scaled by its
		// sensitivity, and its pedals work against each other. Neither is smoothed.
		pad_turbo = false;
		if opt.device != 0 {
			player_in.steer = steer_ramp(&mut steer_keys, keyispressed(keys.left), keyispressed(keys.right), frame_dt);
			let pad = sys_pad();
			if pad.present {
				let sens = (if opt.sensitivity >= 0 { opt.sensitivity } else { keys.sensitivity }).clamp(0, 100) as f32;
				let shaped = if opt.device == 3 {
					(pad.steer / (((100.0 - sens) + 25.0) * 0.04)).clamp(-1.0, 1.0)
				} else {
					pad.steer.clamp(-1.0, 1.0)
				};
				if shaped.abs() > player_in.steer.abs() {
					player_in.steer = shaped;
				}
				let (throttle, brake) = pad_pedals(opt.device, pad.throttle, pad.brake);
				player_in.throttle = player_in.throttle.max(throttle);
				player_in.brake = player_in.brake.max(brake);
				pad_turbo = pad.button[0];
				player_in.handbrake = player_in.handbrake || pad.button[1];
				horn_now = horn_now || pad.button[2];
			}
		}
		let phase0 = racers[0].rules.phase;
		// The horn (FUN_0046f050): again and again while the key is held, never cut off.
		if horn_now && phase0 != RaceRules::COUNTDOWN {
			sound.effect("HORN2");
		}
		// T: the player's car says something (FUN_0044ee00).
		if keyispressed(b'T' as i32) && phase0 != RaceRules::COUNTDOWN {
			sound.taunt();
		}
		// The turbo (FUN_0044e970): a tenth of a unit every 100 ms while burning, so a full
		// tank lasts ten seconds; fast forward burns it for free.
		let want_turbo =
			phase0 == RaceRules::RACING && (fast_left > 0.0 || (!autopilot && (keyispressed(keys.turbo) || pad_turbo)));
		turbo_tick += frame_dt;
		if !want_turbo {
			turbo_on = false;
			// Counted from the last tick (0x44e9c2): a fresh press ticks at once.
			turbo_tick = turbo_tick.min(0.1);
		} else {
			while turbo_tick >= 0.1 {
				turbo_tick -= 0.1;
				if fast_left > 0.0 {
					turbo_on = true;
				} else if turbo >= 1.0 {
					turbo -= 1.0;
					turbo_on = true;
				} else {
					turbo_on = false;
				}
			}
		}
		// Heard once each time the key goes down, cut off as it is let go.
		if !want_turbo && turbo_heard {
			sound.stop_effect("TURBO");
			turbo_heard = false;
		} else if turbo_on && !turbo_heard {
			sound.effect("TURBO");
			turbo_heard = true;
		}
		player_in.turbo = turbo_on;
		let limits = [4, 5, 6].map(|t| police_rules.zone_limit(t).unwrap_or(0.0));
		while acc >= STEP {
			// Refresh the keyboard input per step (not just per frame): at a low frame
			// rate a frame's worth of steps would otherwise all drive on stale keys.
			if !autopilot && opt.device == 0 {
				player_in.steer = steer_ramp(&mut steer_keys, keyispressed(keys.left), keyispressed(keys.right), STEP);
				player_in.throttle = if keyispressed(keys.up) { 1.0 } else { 0.0 };
				player_in.brake = if keyispressed(keys.down) { 1.0 } else { 0.0 };
				player_in.handbrake = keyispressed(keys.handbrake);
			}
			lights_red = LIGHT_CYCLE[light_step].0 == 2;
			// Only a wheel's pedals are taken as they are.
			let mut driver = player_in;
			if opt.device != 3 {
				[driver.throttle, driver.brake] =
					pedal_ramp(&mut pedals, player_in.throttle > 0.0, player_in.brake > 0.0, STEP);
			}
			for rc in racers.iter_mut() {
				if !rc.hidden {
					rc.prev_pos = rc.car.pos;
					rc.prev_yaw = rc.car.yaw;
					rc.prev_steer = rc.car.steer;
					rc.prev_wheel_spin = rc.car.wheel_spin;
					rc.prev_suspension = rc.car.sprung();
				}
			}
			// Every car's node of the drive map, for the drivers to see each other by.
			for rc in racers.iter_mut() {
				if !rc.hidden {
					rc.ai.locate(&track, &rc.car);
				}
			}
			let about: Rc<Vec<AiCar>> = Rc::new(
				racers
					.iter()
					.map(|rc| AiCar {
						node: if rc.hidden { -2 } else { rc.ai.node },
						pos: rc.car.pos,
						speed: rc.car.vel[0] * rc.car.yaw.sin() + rc.car.vel[2] * rc.car.yaw.cos(),
						traffic: rc.traffic,
						horn: rc.player && horn_now,
						halting: rc.traffic && rc.ai.traffic.halting,
					})
					.collect(),
			);
			for ri in 0..racers.len() {
				if racers[ri].hidden {
					continue;
				}
				let phase0 = racers[0].rules.phase;
				let wrecked = racers[0].damage >= 1100.0;
				racers[ri].ai.others = Some(about.clone());
				racers[ri].ai.me = ri;
				racers[ri].ai.frame = frame_dt;
				racers[ri].ai.steer_law = steer_law;
				racers[ri].ai.red_light = if racers[ri].traffic { Some(lights_red) } else { None };
				let mut ci = CarInput::default();
				if (racers[ri].police == Racer::WAITING && (!racers[ri].supercop || phase0 == RaceRules::COUNTDOWN))
					|| racers[ri].police == Racer::PARKED
				{
					ci.hold = true;
				} else if racers[ri].police == Racer::ON_PATH {
					let rc = &mut racers[ri];
					let (i, end) = rc.ai.follow_path(&rc.car, STEP);
					ci = i;
					if end {
						// FUN_00413520: gone, stopped, or on as one of the traffic.
						match rc.path.map(|pi| paths[pi].r#type) {
							Some(Path::PCOP_DEADEND | Path::GPCOP_DEADEND) => rc.hidden = true,
							Some(Path::PCOP_WAYPOINT | Path::GPCOP_WAYPOINT) => rc.police = Racer::GAVE_UP,
							_ => rc.police = Racer::PARKED,
						}
					}
				} else if racers[ri].police == Racer::CHASING || racers[ri].police == Racer::WAITING {
					let ti = racers[ri].target;
					let (rc, t) = pair_mut(&mut racers, ri, ti);
					if rc.supercop && wrecked {
						// 0x421790, FUN_0041fb50: it stops once the player's car is a wreck.
						ci = CarInput { handbrake: true, ..Default::default() };
					} else if rc.supercop {
						rc.ai.target_node = t.ai.node;
						ci = rc.ai.supercop(&track, &rc.car, &t.car, STEP, &supercop_law);
					} else {
						let act = rc.plan.action(&police_rules);
						let (i, doing) = rc.ai.cop(&track, &rc.car, &t.car, STEP, act);
						ci = i;
						rc.plan.advance(&police_rules, doing, STEP);
					}
				} else if racers[ri].police == Racer::GAVE_UP {
					let rc = &mut racers[ri];
					ci = rc.ai.act_like_traffic(&track, &rc.car, STEP);
				} else if racers[ri].traffic {
					let rc = &mut racers[ri];
					rc.ai.drive_traffic(&track, &rc.car);
					let (sin, cos) = rc.car.yaw.sin_cos();
					let forward = rc.car.vel[0] * sin + rc.car.vel[2] * cos;
					let mut want = forward;
					if rc.ai.traffic.halting {
						// FUN_00414c00
						want -= 3.0 * STEP * forward;
						rc.car.yaw_rate -= 3.0 * STEP * rc.car.yaw_rate;
					} else if rc.ai.traffic.leaving {
						// FUN_004150e0
						want = if forward >= limits[0] { limits[0] } else { forward + 5.0 * STEP };
						want = want.max(5.0);
					}
					rc.car.vel[0] += sin * (want - forward);
					rc.car.vel[2] += cos * (want - forward);
					let [drive, side] = rc.ai.traffic.push;
					rc.car.slide(drive, side, rc.ai.traffic.steered, STEP);
					ci = CarInput::default();
				} else {
					let rc = &mut racers[ri];
					ci = if rc.player && !autopilot { driver } else { rc.ai.drive(&track, &rc.car, STEP) };
				}
				let rc = &mut racers[ri];
				if rc.player && autopilot {
					ci.turbo = player_in.turbo;
				}
				// STATE_TOTAL_LOSS: a wrecked computer car lets go of everything.
				if !rc.player && rc.damage >= 1099.0 {
					ci.throttle = 0.0;
					ci.brake = 0.0;
					ci.steer = 0.0;
					ci.turbo = false;
				}
				// FreezeRacers: the others stand still for a while.
				if freeze_left > 0.0 && !rc.player && !rc.traffic && rc.police == Racer::NONE {
					ci.throttle = 0.0;
					ci.hold = true;
				}
				if !rc.racing() {
					rc.rules.phase = RaceRules::RACING;
				}
				// No driving before the start; after the finish the car rolls out.
				if rc.rules.phase != RaceRules::RACING || (rc.police != Racer::NONE && phase0 == RaceRules::COUNTDOWN) {
					ci.throttle = 0.0;
					// The brake also reverses: only while it rolls on.
					let rolling = rc.car.vel[0] * rc.car.yaw.sin() + rc.car.vel[2] * rc.car.yaw.cos() > 0.5;
					ci.brake = if rolling { 0.3 } else { 0.0 };
					ci.hold = rc.rules.phase == RaceRules::COUNTDOWN;
					if ci.hold {
						ci.steer = 0.0;
					}
					rc.ai.stuck = 0.0;
				}
				rc.car.wall_hit = 0.0;
				rc.car.step(&world, &ci, STEP);
				if rc.car.wall_hit > 0.0 && !rc.traffic {
					// Against the world: speed (game units/s) x half its mass x how upright
					// the face is (the port's walls all are).
					let imp = rc.car.wall_hit * 10.0 * rc.car.spec.knock_mass / 2.0;
					let since = clock - rc.last_hit;
					let invulnerable = rc.player && (invulnerable_left > 0.0 || phase0 != RaceRules::RACING);
					let hurt = rc.hit(&damage_table, imp, clock, invulnerable);
					let at = [rc.car.pos[0], rc.car.pos[1] + 5.0, rc.car.pos[2]];
					knock_fx(&mut fx, rc, &at, imp, hurt);
					knock_sound(&mut sound, rc, imp, true, since);
				}
				if rc.racing() {
					let chunk = rc.car.chunk;
					rc.rules.update(STEP, chunk);
				}
			}
			if !racers[0].rules.clock_on && racers[0].rules.past_start() {
				racers.iter_mut().for_each(|rc| rc.rules.clock_on = true);
			}
			for i in 0..racers.len() {
				for j in i + 1..racers.len() {
					if racers[i].hidden || racers[j].hidden {
						continue;
					}
					let v = {
						let (a, b) = pair_mut(&mut racers, i, j);
						collide(&mut a.car, &mut b.car, [a.traffic, b.traffic])
					};
					if v <= 0.0 {
						continue;
					}
					// Car against car: speed x the other's mass (at most 1666.7).
					for side in 0..2 {
						let (mi, oi) = if side != 0 { (j, i) } else { (i, j) };
						if racers[mi].traffic {
							continue;
						}
						let o_mass = racers[oi].car.spec.knock_mass;
						let o_traffic = racers[oi].traffic;
						let o_police = racers[oi].police;
						let o_entry = racers[oi].entry;
						let phase0 = racers[0].rules.phase;
						let imp = v * 10.0 * o_mass.min(1666.7);
						let me_ = &mut racers[mi];
						let since = clock - me_.last_hit;
						let invulnerable = me_.player && (invulnerable_left > 0.0 || phase0 != RaceRules::RACING);
						let hurt = me_.hit(&damage_table, imp, clock, invulnerable);
						let me_player = me_.player;
						let mut at = [0.0f32; 3];
						for a in 0..3 {
							at[a] =
								(racers[i].car.pos[a] + racers[j].car.pos[a]) / 2.0 + if a == 1 { 5.0 } else { 0.0 };
						}
						knock_fx(&mut fx, &racers[mi], &at, imp, hurt);
						knock_sound(&mut sound, &racers[mi], imp, false, since);
						// ai_racer.cpp: a racer bumped by the player has its say.
						if me_player && !o_traffic && o_police == Racer::NONE && o_entry < 5 {
							comm.post(&format!("~racer{}collision", o_entry), o_entry, clock);
						}
					}
				}
			}
			// Knocking the loose objects about: a heavy one hurts like a car of its
			// mass. Whoever knocks it, one at rest sounds, and mailboxes, bins and paper burst.
			for ri in 0..racers.len() {
				if racers[ri].hidden {
					continue;
				}
				let (v, hit_obj) = loose.hit(&mut racers[ri].car, &track);
				let Some(hi) = hit_obj else { continue };
				if v < 0.5 {
					continue;
				}
				let phase0 = racers[0].rules.phase;
				let rc = &mut racers[ri];
				let l = &mut loose.list[hi];
				if !l.burst {
					if let Some(s) = l.sound {
						sound.effect_at(s, &l.pos, &l.vel);
					} else if !l.sound3d.is_empty() && !l.sound3d_loops {
						sound.effect_at(&l.sound3d, &l.pos, &l.vel);
					}
					let kind = match track.objects[l.obj].r#type {
						19 => Effects::TRASH,
						20 => Effects::MAIL,
						22 => Effects::PAPER,
						_ => Effects::SCENERY_KINDS,
					};
					if kind != Effects::SCENERY_KINDS {
						let dir = [rc.car.yaw.sin(), 0.0, rc.car.yaw.cos()];
						fx.scenery(kind, &l.pos, &dir, v, frame_dt);
					}
					l.burst = l.moving;
				}
				if rc.traffic || l.mass < 100.0 {
					continue;
				}
				let imp = v * 10.0 * (if l.hinged { 300.0 } else { l.mass }).min(1666.7);
				let since = clock - rc.last_hit;
				let invulnerable = rc.player && (invulnerable_left > 0.0 || phase0 != RaceRules::RACING);
				let hurt = rc.hit(&damage_table, imp, clock, invulnerable);
				let at = [l.pos[0], rc.car.pos[1] + 5.0, l.pos[2]];
				knock_fx(&mut fx, rc, &at, imp, hurt);
				knock_sound(&mut sound, rc, imp, false, since);
			}
			loose.update(STEP, &world, &track);
			if loose.down() != world.poles.len() {
				world.poles = loose.poles();
			}
			acc -= STEP;
			clock += STEP;
		}
		let alpha = (acc / STEP).clamp(0.0, 1.0);
		sound.engine(&racers[0].car, clock);
		// The other cars' engines, as recorded (FUN_0040d490); a police car's source is its
		// siren.
		let player = (racers[0].car.pos, racers[0].car.yaw, racers[0].ai.node);
		let mut honking = racers.iter().any(|rc| rc.horn.is_some());
		for rc in racers.iter_mut() {
			if rc.player || rc.car.spec.sound.is_empty() {
				continue;
			}
			// FUN_00414950: while it honks, TOETER is where its engine was, and the engine
			// goes on as it last was.
			if rc.traffic {
				let honks = honks_at(&track.drive, rc.ai.node, &rc.car, player);
				if honks && !honking {
					rc.horn = Some(0);
					honking = true;
				} else if !honks && let Some(v) = rc.horn.take() {
					sound.stop_voice(v);
					honking = false;
				}
			}
			if let Some(v) = &mut rc.horn {
				sound.positioned(v, "TOETER", &rc.car.pos, &rc.car.vel);
				continue;
			}
			if !rc.hidden && rc.police == Racer::NONE {
				sound.positioned(&mut rc.engine_voice, &rc.car.spec.sound, &rc.car.pos, &rc.car.vel);
			} else if rc.engine_voice != 0 {
				sound.stop_voice(rc.engine_voice);
				rc.engine_voice = 0;
			}
		}
		// The radar (Flitspaal, TrackObject type 7). 0x4a70a0: the triggers of the chunk the
		// player enters (of the one left, going back).
		if racers[0].rules.phase == RaceRules::RACING {
			let chunk = racers[0].car.chunk;
			if chunk != flits_chunk && chunk >= 0 && flits_chunk >= 0 {
				// Round the end of the road: the first chunk after the last is forwards.
				let forward = (chunk > flits_chunk && !(flits_chunk == 0 && chunk == n - 1))
					|| (chunk == 0 && flits_chunk == n - 1);
				for t in flits_triggers[if forward { chunk } else { flits_chunk } as usize] {
					match t {
						1 if chunk > flits_chunk && racers[0].car.speed_kmh() as i32 > flits_limit => {
							money = (money - 50).max(0);
							hud.say(TXT_FLASH_FINE, "FLITS BOETE  -50 EURO");
							sound.effect("FLITS");
							hud.white = 2;
						}
						4 => flits_limit = 50,
						5 => flits_limit = 70,
						6 => flits_limit = 100,
						8 => flits_limit = 120,
						_ => {}
					}
				}
			}
			flits_chunk = chunk;
			for t in 0..radar_traps.len() {
				let Some(lo) = loose.find(radar_traps[t]) else { continue };
				// Once a race: nothing stands it up again.
				if trap_down[t] || !(lo.moving || lo.tilt > 0.0) {
					continue;
				}
				// 0x4544c0, 0x451f90: any knock, whoever gave it and wherever, earns the
				// player the radar bonus (language.ini 51, game.ini radarbonus).
				trap_down[t] = true;
				money = (money + 100).min(999999);
				hud.say(TXT_RADAR_BONUS, "FLITS BONUS  +100 EURO");
				// 0x452020: its trigger is gone from the next 20 chunks.
				let from = track.objects[radar_traps[t]].chunk;
				for i in 0..20 {
					for trigger in &mut flits_triggers[(from + i).rem_euclid(n) as usize] {
						if *trigger == 1 {
							*trigger = 0;
						}
					}
				}
			}
		}
		// A wreck smokes (damage over 900, front or back): FUN_00426530, a puff each 200 ms.
		if frame_dt < 1.0 / 12.0 {
			for rc in &mut racers {
				if rc.damage <= 900.0 || clock - rc.last_smoke <= 0.2 {
					continue;
				}
				rc.last_smoke = clock;
				let (right, up, fwd) = rc.car.axes();
				let lx = (random(&mut rnd) % 10) as f32 - 5.0;
				// At the body's front or back end (half its mesh length).
				let half_len =
					rc.model.body.as_ref().map_or(rc.car.spec.wheel_front[2].abs(), |b| (b.max[2] - b.min[2]) / 2.0);
				let lz = if rc.damage_model.smoke_front { half_len } else { -half_len };
				let mut p = [0.0f32; 3];
				let v = [rc.car.vel[0], 0.0, rc.car.vel[2]];
				for a in 0..3 {
					p[a] = rc.car.pos[a] + right[a] * lx + up[a] * 5.0 + fwd[a] * lz;
				}
				fx.smoke(&p, &v, true);
			}
		}
		// The player's tyres: smoke and marks when they slide (gfx_wolk, gfx_skid).
		{
			let car = &racers[0].car;
			let (right, _up, fwd) = car.axes();
			let level = slip_level(car);
			tyre_clock += frame_dt;
			let mut wheels = [[0.0f32; 3]; 2];
			for (side, p) in wheels.iter_mut().enumerate() {
				let wx = (if side != 0 { 1.0 } else { -1.0 }) * car.spec.wheel_rear[0];
				for a in 0..3 {
					p[a] = car.pos[a] + right[a] * wx + fwd[a] * car.spec.wheel_rear[2];
				}
				if level > 0 && tyre_clock >= 0.2 && frame_dt < 1.0 / 12.0 {
					let v = [car.vel[0], 0.0, car.vel[2]];
					fx.smoke(p, &v, false);
				}
			}
			fx.skid(&wheels, &car.vel, level, clock);
			if tyre_clock >= 0.2 {
				tyre_clock = 0.0;
			}
			// plr_car.cpp SLIP: the tyres squealing from level 1, volume
			// min(level*5+60, 100)%, pitch rising with the level.
			let slip = level >= 1 && racers[0].rules.phase == RaceRules::RACING && sound.has_effects();
			if slip && slip_voice == 0 {
				slip_voice = sound.r#loop("SLIP");
			}
			if slip_voice != 0 {
				sound.set(slip_voice, (level * 5 + 60).min(100), level * 4 - 4);
			}
			if !slip && slip_voice != 0 {
				sound.stop_voice(slip_voice);
				slip_voice = 0;
			}
		}
		{
			let car = &racers[0].car;
			let (right, _up, fwd) = car.axes();
			let mut dir = [fwd[0], 0.0, fwd[2]];
			let l = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt();
			if l > 0.0 {
				dir[0] /= l;
				dir[2] /= l;
			}
			let speed = (car.vel[0] * car.vel[0] + car.vel[2] * car.vel[2]).sqrt();
			for t in scenery_triggers.iter_mut() {
				let opos = track.objects[t.obj].pos;
				let dx = opos[0] - car.pos[0];
				let dz = opos[2] - car.pos[2];
				let reach = t.radius + car_radius;
				let touching = dx * dx + dz * dz < reach * reach;
				let arrived = touching && !t.touching;
				t.touching = touching;
				if t.kind == Effects::MUD || t.kind == Effects::WATER {
					if !touching {
						continue;
					}
					for side in 0..2 {
						let mut p = [0.0f32; 3];
						for a in 0..3 {
							p[a] = car.pos[a]
								+ right[a] * (if side != 0 { 1.0 } else { -1.0 }) * car.spec.wheel_rear[0]
								+ fwd[a] * car.spec.wheel_rear[2];
						}
						p[1] = car.pos[1];
						fx.scenery(t.kind, &p, &dir, speed, frame_dt);
						fx.scenery(
							if t.kind == Effects::MUD { Effects::MUD_BITS } else { Effects::WATER_DROPS },
							&p,
							&dir,
							speed,
							frame_dt,
						);
					}
				} else if arrived {
					fx.scenery(t.kind, if t.kind == Effects::LEAVES { &car.pos } else { &opos }, &dir, speed, frame_dt);
				}
			}
		}
		{
			let (_right, _up, fwd) = racers[0].car.axes();
			let v = &racers[0].car.vel;
			fx.player_speed = (v[0] * fwd[0] + v[1] * fwd[1] + v[2] * fwd[2]).abs();
		}
		fx.update(frame_dt, clock);
		for rc in racers.iter_mut() {
			if rc.hidden {
				continue;
			}
			if let Some(g) = world.ground(rc.car.pos[0], rc.car.pos[2], rc.car.pos[1] + 10.0, rc.car.chunk) {
				let (_right, _up, fwd) = rc.car.axes();
				let v = &rc.car.vel;
				let along = (v[0] * fwd[0] + v[1] * fwd[1] + v[2] * fwd[2]).abs();
				let part = 1.0f32.min((along * 0.1 + 1.0) * frame_dt);
				for (light, want) in rc.light.iter_mut().zip(g.colour.to_ne_bytes()) {
					*light += (want as f32 - *light) * part;
				}
			}
		}
		// The paths come into play as the player comes into their first chunk, once a lap
		// (FUN_00464cf0).
		let car_chunk = racers[0].car.chunk;
		let phase0 = racers[0].rules.phase;
		let mut started = vec![false; paths.len()];
		if car_chunk != path_chunk && phase0 == RaceRules::RACING {
			path_chunk = car_chunk;
			let lap = racers[0].rules.lap;
			for (pi, pa) in paths.iter().enumerate() {
				if pa.starts(car_chunk, lap, path_ran[pi]) {
					path_ran[pi] = lap;
					started[pi] = true;
				}
			}
		}
		for rc in racers.iter_mut() {
			if rc.path.is_some_and(|pi| started[pi]) && rc.hidden && rc.police == Racer::WAITING {
				rc.hidden = false;
				rc.police = Racer::ON_PATH;
			}
		}
		{
			for v in vehicles.iter_mut() {
				let path = &paths[v.path];
				// One car after another (0x466a74), each taking 5 to 9 s after the first.
				let next = v.active && v.f >= 1.0 && path.r#type == Path::RANDOM_TRAFFIC;
				if started[v.path] || next {
					v.active = true;
					v.f = 0.0;
					v.time = if next { (random(&mut rnd) % 5) as f32 + 5.0 } else { path.time };
					if path.r#type == Path::RANDOM_TRAFFIC && !traffic.kinds.is_empty() {
						let i = random(&mut rnd) as usize % traffic.kinds.len();
						let spec = &traffic.kinds[i].spec;
						v.model = models.entry(spec.animation.clone()).or_default().clone();
					}
				}
				if !v.active {
					continue;
				}
				let was = path.at(v.f).0;
				v.f = (v.f + frame_dt / v.time).min(1.0);
				let (p, _yaw) = path.at(v.f);
				if let Some(s) = v.sound {
					// m/s; positions are decimetres.
					let vel = [0, 1, 2].map(|i| if frame_dt > 0.0 { (p[i] - was[i]) / frame_dt / 10.0 } else { 0.0 });
					sound.positioned(&mut v.voice, s, &p, &vel);
				}
				// At its end it stays, till the player comes into the chunk for that (0x4665d5).
				if path.end != 0 && path.end == car_chunk {
					v.active = false;
					if v.voice != 0 {
						sound.stop_voice(v.voice);
						v.voice = 0;
					}
				}
			}
		}
		// What the communicator hears about: the road's triggers as the player reaches them,
		// the police setting off, rivals overtaking.
		if car_chunk >= 0 && car_chunk != comm_chunk && phase0 == RaceRules::RACING {
			comm_chunk = car_chunk;
			let rch = &track.road.chunks[car_chunk as usize];
			for t in [rch.a, rch.b] {
				sound.passed(t);
				if t == 45 && checkpoint_time > 0.0 {
					time_limit += checkpoint_time;
					ticked = -1;
					sound.effect("CHECKPOINT");
				}
				comm.passed(t, position_of(&racers, 0, &track), clock);
			}
		}
		{
			for rc in racers.iter_mut() {
				if rc.police == Racer::CHASING && rc.was_police != Racer::CHASING {
					// FUN_0040d6f0; the Supercop has no such call.
					if rc.target == 0 && !rc.supercop {
						sound.pursuit();
					}
				}
				rc.was_police = rc.police;
			}
			// ai_new.cpp: "~racer%dpassing" as the player loses a place, about the racer now
			// just ahead; "passed" as it wins one, about the one now just behind.
			let now_place = position_of(&racers, 0, &track);
			if phase0 == RaceRules::RACING
				&& place > 0 && let Some((at, how)) = passing(place, now_place)
				&& let Some(ri) =
					(1..racers.len()).find(|&i| racers[i].racing() && position_of(&racers, i, &track) == at)
			{
				let entry = racers[ri].entry;
				comm.post(&format!("~racer{entry}{how}"), entry, clock);
			}
			place = now_place;
		}
		comm.update(clock, frame_dt, &mut sound);
		sound.update();
		// The rivals: their place in the race (FUN_0041a300), catch-up (FUN_00403490) and
		// what they do to the player (FUN_00404f30, FUN_00405190).
		{
			struct Rival {
				place: i32,
				chunk: i32,
				speed: f32,
				racer: bool,
			}
			let field: Vec<Rival> = (0..racers.len())
				.map(|i| {
					let r = &racers[i];
					let speed = r.car.vel[0] * r.car.yaw.sin() + r.car.vel[2] * r.car.yaw.cos();
					Rival { place: position_of(&racers, i, &track) - 1, chunk: r.car.chunk, speed, racer: r.racing() }
				})
				.collect();
			let total = n * racers[0].rules.laps.max(1);
			let last = field.iter().filter(|r| r.racer).count() as i32 - 1;
			let (me, rest) = racers.split_at_mut(1);
			let me = &me[0];
			for (k, rc) in rest.iter_mut().enumerate() {
				if !rc.racing() {
					continue;
				}
				let mine = &field[k + 1];
				let d = chunk_diff(mine.chunk, field[0].chunk, n);
				let before = mine.place < field[0].place;
				let behind = field.iter().enumerate().find(|(_, r)| r.racer && r.place == mine.place + 1);
				let gap = behind.map_or(0, |(_, r)| chunk_diff(mine.chunk, r.chunk, n));
				let tenth = ((rc.rules.progress as i32).max(0) * 100 / total) as f32 * 0.1;
				let want = rc.manners.target_pos[tenth.min(9.5) as usize];
				rc.ai.mode = place_mode(rc.ai.mode, want, mine.place, mine.place == last, gap);
				let follower = behind
					.filter(|(i, _)| before && *i != 0)
					.and_then(|(_, r)| distances.get(r.place as usize).map(|&most| (r.speed, gap.abs(), most)));
				let mut cap = catch_up.cap(opt.league, field[0].speed, d, follower);
				if rc.ai.mode == 2
					&& let Some((_, r)) = behind
				{
					cap = cap.min(r.speed);
				}
				rc.ai.cap = cap;

				let a = angle_to(&rc.car, me.car.pos[0], me.car.pos[2]);
				let level = a.abs() > 512.0 && a.abs() < 1536.0;
				let was = rc.provoked;
				let m = &rc.manners;
				rc.provoked = if m.irritating {
					before && if was { d != 0 && d.abs() < 6 } else { d > -2 && d < 8 }
				} else if m.aggressive {
					if was { rc.ai.beside(&track, me.ai.node) } else { d == 0 && a.abs() < 1324.0 }
				} else if m.pushing {
					if was {
						field[0].speed >= 30.0 && d.abs() < 2 && level
					} else {
						field[0].speed > 35.0 && d == 0 && level
					}
				} else {
					false
				};
				let pushing = rc.provoked && !m.irritating && !m.aggressive;
				rc.ai.lane = if rc.provoked && !pushing {
					rc.ai.lane_towards(&track, &rc.car, &me.car)
				} else {
					LaneDir::Straight
				};
				if !pushing {
					rc.ai.push = None;
				} else if rc.ai.push.is_none() {
					rc.ai.push = Some((if a > 0.0 { LaneDir::Right } else { LaneDir::Left }, 0.0));
				}
			}
		}
		if phase0 == RaceRules::RACING {
			let car = &racers[0].car;
			// Against the road's way (Car_main.cpp FUN_00429360): an instantaneous
			// heading check against the way's direction, no timer or speed test;
			// the sign blinks with the clock's fractional part past 0.4.
			let nc = (car.chunk + 1) % track.road.chunks.len() as i32;
			let a = &track.road.chunks[car.chunk.max(0) as usize].pos;
			let b = &track.road.chunks[nc as usize].pos;
			let rx = b[0] - a[0];
			let rz = b[2] - a[2];
			let rl = (rx * rx + rz * rz).sqrt();
			let dot = if rl > 0.0 { (car.yaw.sin() * rx + car.yaw.cos() * rz) / rl } else { 1.0 };
			hud.wrong_way = dot < 0.0 && (clock - clock.floor()) > 0.4;
			if dot < 0.0 {
				comm.wrong_way();
			}
		} else {
			hud.wrong_way = false;
		}
		// ai_carc.cpp FUN_00403170: how long no wheel has touched the ground.
		if phase0 == RaceRules::RACING && racers[0].car.airtime > reset_wait {
			hud.say(TXT_RESET, "DRUK ENTER/RETURN VOOR RESET");
		}
		hud.frame_dt = frame_dt;
		// A lap done (Tr_finis.cpp FUN_00456a30): the last one is announced, unless the lap
		// was the track's record.
		{
			let rules = &racers[0].rules;
			if rules.lap_times.len() > laps_seen {
				laps_seen = rules.lap_times.len();
				let lap = *rules.lap_times.last().unwrap();
				if rules.circuit && (lap_record <= 0.0 || lap < lap_record) {
					lap_record = lap;
				} else if laps_seen as i32 == rules.laps - 1 {
					hud.say(TXT_LAST_LAP, "LAATSTE RONDE");
				}
			}
		}
		hud.money = money;
		hud.faces.clear();
		{
			let mut field: Vec<(usize, i32)> = Vec::new();
			for (ri, rc) in racers.iter().enumerate() {
				if !rc.traffic && rc.police == Racer::NONE {
					field.push((ri, position_of(&racers, ri, &track)));
				}
			}
			field.sort_by_key(|x| x.1);
			for &(ri, _) in &field {
				let rc = &racers[ri];
				hud.faces.push(Face {
					car: rc.entry,
					player: rc.player,
					finish: if rc.rules.phase == RaceRules::FINISHED { rc.rules.time } else { -1.0 },
				});
			}
		}
		hud.owner_damage = 0.0;
		for rc in &racers {
			if !rc.traffic && rc.police == Racer::NONE && rc.entry == comm.owner {
				hud.owner_damage = rc.damage;
			}
		}
		light_time += frame_dt;
		if light_time >= LIGHT_CYCLE[light_step].1 {
			light_step = (light_step + 1) % 3;
			light_time = 0.0;
		}
		{
			// A knock ends a scripted one's (Bonus.dso's OnRevive of the barrel organ).
			ambients.retain(|am| {
				let knocked = am.moved.is_some_and(|li| loose.list[li].burst);
				if knocked && am.voice != 0 {
					sound.stop_voice(am.voice);
				}
				!knocked
			});
			for am in ambients.iter_mut() {
				let (at, vel) = match am.moved {
					Some(li) => (loose.list[li].pos, loose.list[li].vel),
					None => (track.objects[am.obj].pos, [0.0; 3]),
				};
				sound.positioned(&mut am.voice, &am.file, &at, &vel);
			}
		}
		for a in animated.values_mut() {
			a.elapsed += frame_dt.min(0.1) * 1000.0;
			if a.elapsed >= a.frames[a.step].1 as f32 {
				a.step = (a.step + 1) % a.frames.len();
				a.elapsed = 0.0;
			}
		}
		for rc in racers.iter_mut() {
			if !rc.pieces.is_empty() {
				let (at, vel) = (rc.car.pos, rc.car.vel);
				update_pieces(
					rc,
					clock,
					&damage_table,
					&track,
					&mut meshes,
					&textures,
					&world,
					&mut debris,
					&mut || break_sound(&mut sound, &mut rnd, &at, &vel),
				);
			}
		}
		freeze_left = 0.0f32.max(freeze_left - frame_dt);
		invulnerable_left = 0.0f32.max(invulnerable_left - frame_dt);
		if cheat_invincible {
			invulnerable_left = invulnerable_left.max(0.5);
		}
		if fast_left > 0.0 && {
			fast_left -= frame_dt;
			fast_left <= 0.0
		} {
			fov_target = camera::FOV; // OnTurnoff: ChangeFOV(0.375)
		}
		fov += (fov_target - fov) * (frame_dt / (if fov_target > camera::FOV { 1.0 } else { 0.5 })).min(1.0);
		{
			let car_pos = racers[0].car.pos;
			let car_r = racers[0]
				.model
				.body
				.as_ref()
				.map_or_else(|| racers[0].car.spec.wheel_front[0].max(8.0) + 4.0, |m| mesh_radius_xz(m));
			for b in bonuses.iter_mut() {
				let obj = &track.objects[b.obj];
				let k = bonus_kind(&obj.animation);
				if b.state == Bonus::WAITING && racers[0].rules.phase == RaceRules::RACING {
					let dx = obj.pos[0] - car_pos[0];
					let dz = obj.pos[2] - car_pos[2];
					if dx * dx + dz * dz < (b.radius + car_r) * (b.radius + car_r) {
						b.state = Bonus::FADING;
						b.taken = clock;
						if let Some(k) = k {
							money = (money + k.money).min(999999);
							turbo = (turbo + k.turbo).min(100.0);
							racers[0].damage = (racers[0].damage - k.repair).max(0.0);
							if k.anim == "pw_godm" {
								invulnerable_left = restart(&mut invulnerable_len, invulnerable_left, 20.0); // MakeInvulnerable(20)
							}
							if k.anim == "pw_stop" {
								freeze_left = restart(&mut freeze_len, freeze_left, 6.0); // FreezeRacers(6)
							}
							if k.anim == "pw_fastf" {
								fast_left = restart(&mut fast_len, fast_left, 4.0); // FastForward(4, 4000)
								fov_target = camera::FOV_FAST; // ChangeFOV(0.6)
							}
							if trace {
								println!(
									"race: picked up {} at {:.1} s: money {}, turbo {:.0}",
									obj.animation, clock, money, turbo
								);
							}
							hud.say(k.text, "");
							sound.effect(k.sound);
						}
					}
				} else if b.state == Bonus::FADING && clock - b.taken >= 3.0 {
					b.state = Bonus::GONE;
				} else if b.state == Bonus::GONE
					&& let Some(k) = k
					&& k.respawn >= 0.0
					&& clock - b.taken >= k.respawn
				{
					b.state = Bonus::WAITING;
				}
			}
		}
		// The police (ai_cops.cpp): a waiting car sets off after a racer 2 chunks
		// behind it at or over that racer's speed-zone limit (at most CopsPerPlayer
		// after the player, CopsPerRacer after each computer racer); it gives up
		// when its tactic is over or the chunk gap passes 50 either way.
		// Speed zones first (FUN_00412270): triggers 4, 5, 6, 8, of the chunk or of the
		// drive map node, set a racer's limit.
		for r in racers.iter_mut() {
			if r.car.chunk >= 0 {
				let [a, b] = triggers[r.car.chunk as usize];
				let node = track.drive.get(r.ai.node.max(0) as usize).map_or(0, |d| d.trigger);
				for t in [a, b, node] {
					if let Some(lim) = police_rules.zone_limit(t) {
						r.zone_limit = lim;
					}
				}
			}
		}
		for ri in 0..racers.len() {
			if racers[ri].police == Racer::NONE || racers[ri].hidden {
				continue;
			}
			let car_chunk = racers[0].car.chunk;
			if racers[ri].supercop
				&& phase0 == RaceRules::RACING
				&& supercop_near(racers[racers[ri].target].car.chunk, racers[ri].car.chunk, n)
			{
				comm.post("SYSTEM_copalert", -1, clock);
			}
			{
				let rc = &mut racers[ri];
				// The Supercop patrols as a waiting car until it takes up the chase.
				if rc.supercop && phase0 == RaceRules::RACING && rc.police != Racer::GAVE_UP {
					let hunting = rc.ai.hunt.state != Hunt::Patrol;
					rc.police = if hunting { Racer::CHASING } else { Racer::WAITING };
					if let Some(say) = rc.ai.hunt.say.take() {
						comm.post(say, -1, clock);
					}
					// Cheat: patrolling CheatThreshHoldDistance chunks behind, it is put back
					// CheatReplaceDistance behind the player (FUN_0041f070); wrecked, it is out.
					let behind = ((car_chunk - rc.car.chunk) % n + n) % n;
					if !hunting && supercop_cheat && behind >= supercop_cheat_far && behind < n / 2 {
						rc.car.place(&world, &track, ((car_chunk - supercop_cheat_put) % n + n) % n, 0.0);
					}
					// 0x421490, asked only in these states (FUN_0041e910): its car a wreck, it
					// stays where it is with the handbrake on.
					if rc.damage >= 1100.0
						&& (rc.ai.breaks_free() || matches!(rc.ai.hunt.state, Hunt::Patrol | Hunt::Chase))
					{
						rc.ai.knock_out();
						comm.post("~knock_out", -1, clock);
					}
				}
			}
			if racers[ri].police == Racer::WAITING && !racers[ri].supercop && phase0 == RaceRules::RACING {
				// FUN_00412e20: the racer exactly 2 chunks behind the cop, at or over
				// its zone limit; the player over that of the zone the cop is in, only if no
				// rival is. At most twelve police cars at once.
				let own = police_rules.zone_limit(zone_at(&triggers, racers[ri].car.chunk, false)).unwrap_or(0.0);
				let out = racers.iter().filter(|c| c.police == Racer::CHASING && !c.supercop).count();
				let want = ((racers[ri].car.chunk - 2) % n + n) % n;
				for i in (1..racers.len()).chain([0]) {
					let t = &racers[i];
					if !t.racing() || t.rules.phase != RaceRules::RACING {
						continue;
					}
					let limit = if t.player { police_rules.cops_per_player } else { police_rules.cops_per_racer };
					let speed = t.car.speed_kmh() / 3.6;
					let over = if t.player { speed > own } else { speed >= t.zone_limit };
					if t.car.chunk != want || !over {
						continue;
					}
					if out < 12 && chasing(&racers, i) < limit {
						let rc = &mut racers[ri];
						rc.police = Racer::CHASING;
						rc.target = i;
						rc.chase_time = 0.0;
						rc.ai.stuck = -3.0;
						rc.plan.begin(&police_rules, police_rules.for_kind(&rc.car.spec.name), &mut cop_rnd);
					}
					break;
				}
			}
			// The megaphone sounds from the first cop after the player (FUN_004072b0).
			let first_cop =
				racers.iter().find(|c| c.police == Racer::CHASING && c.target == 0).map(|c| (c.car.pos, c.car.vel));
			let ti = racers[ri].target;
			let t_chunk = racers[ti].car.chunk;
			let t_phase = racers[ti].rules.phase;
			let rc = &mut racers[ri];
			if rc.police == Racer::CHASING {
				rc.chase_time += frame_dt;
				// Give up when the chunk gap to the target passes 50 either way
				// (ai_cfun.cpp FUN_00405590); no chase-time limit in the new AI.
				let mut diff = ((t_chunk - rc.car.chunk) % n + n) % n;
				if diff > n / 2 {
					diff -= n;
				}
				let lost = !rc.supercop && (diff.abs() > 50 || rc.plan.over);
				let out = rc.ai.hunt.state == Hunt::KnockedOut;
				if !out && (lost || phase0 != RaceRules::RACING || t_phase != RaceRules::RACING) {
					rc.police = Racer::GAVE_UP;
				}
			}
			// MEGAPHONE: one call after another all through the step (FUN_00408370); the
			// radio drops those that come while it is busy.
			if rc.police == Racer::CHASING && rc.plan.tactic >= 0 {
				let ct = &police_rules.tactics[rc.plan.tactic as usize];
				if ct.steps[rc.plan.step].0 == CopAction::MEGAPHONE
					&& ti == 0 && let Some((at, vel)) = &first_cop
				{
					sound.megaphone(at, vel);
				}
			}
			// ... and the Supercop's, beside its target (FUN_00420740).
			if std::mem::take(&mut rc.ai.hunt.megaphone)
				&& let Some((at, vel)) = &first_cop
			{
				sound.megaphone(at, vel);
			}
			// The siren, louder the closer the car to the player.
			if rc.police == Racer::CHASING || rc.police == Racer::ON_PATH {
				sound.positioned(&mut rc.siren, "POLITIE_SIRENE", &rc.car.pos, &rc.car.vel);
			} else if rc.siren != 0 {
				sound.stop_voice(rc.siren);
				rc.siren = 0;
			}
		}
		// A cop that gave up drives like traffic, and is gone once it is over thirty chunks
		// from the player (FUN_00405480).
		{
			let pc = racers[0].car.chunk;
			for rc in racers.iter_mut() {
				if rc.police == Racer::GAVE_UP && chunk_diff(pc, rc.car.chunk, n).abs() > 30 {
					rc.hidden = true;
					if rc.siren != 0 {
						sound.stop_voice(rc.siren);
						rc.siren = 0;
					}
				}
			}
		}
		// Traffic: the speed of its zone and the roads it leaves by, as it comes into
		// another chunk (FUN_00415640, FUN_004153a0); gone when out of sight (FUN_00415d20).
		if !traffic.kinds.is_empty() {
			let car_chunk = racers[0].car.chunk;
			let mut with = 0;
			let mut against = 0;
			let mut taken: Vec<usize> =
				racers.iter().filter_map(|rc| rc.ai.traffic.exit.as_ref().map(|e| e.2)).collect();
			for rc in racers.iter_mut() {
				if !rc.traffic {
					continue;
				}
				let chunk = rc.car.chunk;
				let yielding = rc.ai.traffic.yielding.is_some();
				if chunk != rc.was_chunk && chunk >= 0 && rc.ai.traffic.exit.is_none() && !yielding {
					rc.was_chunk = chunk;
					for &(pi, side) in &exits {
						let pa = &paths[pi];
						let always = pa.r#type == Path::EXIT_TRAFFIC_ALWAYS;
						if pa.start == chunk
							&& side != rc.ai.against
							&& (always || (!taken.contains(&pi) && random(&mut rnd) % 100 < 50))
						{
							taken.push(pi);
							let points = pa.points.iter().map(|p| [p.x, p.y, p.z]).collect();
							rc.ai.traffic.exit = Some((Rc::new(points), 0, pi));
							break;
						}
					}
					for t in triggers[chunk as usize] {
						match t {
							4 | 5 | 6 | 8 => {
								rc.ai.traffic.zone_speed = traffic_zone_speed(t, rc.ai.traffic.flags, limits);
							}
							44 => rc.ai.traffic.parked = true,
							_ => {}
						}
					}
				}
				if chunk_diff(chunk, car_chunk, n).abs() > visible || rc.ai.traffic.gone {
					rc.car.chunk = -999; // gone
				} else if !rc.ai.against {
					with += 1;
				} else {
					against += 1;
				}
			}
			for rc in racers.iter_mut() {
				if rc.car.chunk == -999
					&& let Some(v) = rc.horn.take()
				{
					sound.stop_voice(v);
				}
				if rc.car.chunk == -999 && rc.engine_voice != 0 {
					sound.stop_voice(rc.engine_voice);
					rc.engine_voice = 0;
				}
			}
			let mut first = true;
			racers.retain(|rc| std::mem::replace(&mut first, false) || rc.car.chunk != -999);
			// New ones at the edge of sight the way the player faces (FUN_0041ca20): each
			// missing one has a chance of one in five a frame, on a side of the road with at
			// least two lanes there (FUN_0041cae0).
			let ahead = {
				let car = &racers[0].car;
				let (a, b) = (track.road_centre(car_chunk), track.road_centre(car_chunk + 1));
				car.yaw.sin() * (b[0] - a[0]) + car.yaw.cos() * (b[2] - a[2]) >= 0.0
			};
			let edge = (car_chunk + if ahead { visible - 1 } else { 1 - visible }).rem_euclid(n);
			for (go_with, missing) in [(true, traffic.max_with - with), (false, traffic.max_against - against)] {
				let lanes: Vec<usize> = (0..track.drive.len())
					.filter(|&i| node_chunk[i] == edge && node_with[i] == go_with && track.drive[i].next >= 0)
					.collect();
				for _ in 0..missing {
					if frame_dt > 1.0 / 15.0 || random(&mut rnd) % 10 < 8 || lanes.len() < 2 {
						continue;
					}
					let i = lanes[random(&mut rnd) as usize % lanes.len()];
					let dn = &track.drive[i];
					// FUN_0041cfb0: no car within a chunk of it on its side, no traffic (nor the
					// player) within four.
					let clear = racers.iter().all(|o| {
						let d = chunk_diff(o.car.chunk, edge, n).abs();
						let node = o.ai.node.max(0) as usize;
						let side = node_with.get(node).is_none_or(|&w| w == go_with);
						o.hidden || !side || d > 4 || (d > 1 && !o.traffic && !o.player)
					});
					if dn.flags & 4 != 0 || !clear || racers.len() >= racers_capacity {
						continue;
					}
					let Some(kind) = traffic.pick(random(&mut rnd)) else { break };
					let mut t = Racer { traffic: true, ..Default::default() };
					t.car.spec = kind.spec.clone();
					t.model = models.entry(kind.spec.animation.clone()).or_default().clone();
					let bounds =
						t.model.body.as_ref().map_or(([-8.0, 0.0, -20.0], [8.0, 12.0, 20.0]), |m| (m.min, m.max));
					t.car.make_traffic(bounds, t.model.corners(), t.model.bumpers());
					let q = &track.drive[dn.next as usize].pos;
					t.car.place_at(&world, &dn.pos, (q[0] - dn.pos[0]).atan2(q[2] - dn.pos[2]));
					t.ai.traffic.flags = kind.flags;
					t.ai.traffic.zone_speed =
						traffic_zone_speed(zone_at(&triggers, edge, !go_with), kind.flags, limits);
					t.ai.race_lanes = Some(node_with.clone());
					t.ai.against = !go_with;
					t.ai.node = i as i32;
					t.was_chunk = edge;
					t.rules.phase = RaceRules::RACING;
					t.car.vel[0] = t.car.yaw.sin() * 10.0;
					t.car.vel[2] = t.car.yaw.cos() * 10.0;
					racers.push(t);
				}
			}
		}
		let busy = nodes_taken(&racers);
		for rc in racers.iter_mut() {
			// Fallen off the world: back on the road.
			if rc.car.airborne && rc.car.vel[1] < -40.0 {
				rc.respawn(&world, clock, &track, &busy);
			}
			if std::mem::take(&mut rc.ai.hunt.lost) || rc.spins_wildly(frame_dt) {
				rc.respawn(&world, clock, &track, &busy);
			}
			rc.remember(clock);
		}
		if trace && clock >= next_trace {
			let mut cops = 0;
			let mut chasing = 0;
			let mut cars = 0;
			let mut nearest = 1e9f32;
			let car = &racers[0].car;
			for rc in &racers {
				cars += rc.traffic as i32;
				cops += (rc.police != Racer::NONE) as i32;
				if rc.police == Racer::CHASING {
					chasing += 1;
					let dx = rc.car.pos[0] - car.pos[0];
					let dz = rc.car.pos[2] - car.pos[2];
					nearest = nearest.min((dx * dx + dz * dz).sqrt());
				}
			}
			print!(
				"t {:4.0} s  chunk {:3}  {:5.1} km/h  gear {}  lap {}  pos {}  traffic {}  police {}/{}  damage {:.0}",
				clock,
				car.chunk,
				car.speed_kmh(),
				car.gear,
				racers[0].rules.lap,
				position_of(&racers, 0, &track),
				cars,
				chasing,
				cops,
				racers[0].damage
			);
			if chasing != 0 {
				print!(" ({:.0} away)", nearest);
			}
			println!(
				"{}{}{}",
				if car.on_grass { "  grass" } else { "" },
				if car.airborne { "  air" } else { "" },
				if car.touching_wall { "  WALL" } else { "" }
			);
			// Testing: A2_TRACE=3 the rivals as well.
			if trace_env.as_deref().is_some_and(|t| t.starts_with('3')) {
				for (i, rc) in racers.iter().enumerate().filter(|(_, rc)| rc.racing()) {
					let (c, a) = (&rc.car, &rc.ai);
					println!(
						"  rival {} chunk {} at {:.0} {:.0} {:.0} yaw {:.2} {:.1} km/h spin {:.1} node {} wheels {:.1} steer {:.2} stuck {:.1} damage {:.0}{}{}{}",
						i,
						c.chunk,
						c.pos[0],
						c.pos[1],
						c.pos[2],
						c.yaw,
						c.speed_kmh(),
						c.yaw_rate,
						a.node,
						c.wheel_speed[1],
						c.steer,
						a.stuck,
						rc.damage,
						if c.touching_wall { "  WALL" } else { "" },
						if c.airborne { "  air" } else { "" },
						if c.sliding { "  sliding" } else { "" }
					);
				}
			}
			let _ = std::io::stdout().flush();
			next_trace += if trace_env.as_deref().is_some_and(|t| t.starts_with('2')) { 0.2 } else { 1.0 };
		}

		// The camera (cm_main.cpp FUN_004390d0): behind where the car goes; or the driver's.
		let car = &racers[0].car;
		let ppose = racers[0].pose(alpha);
		let (right, up, fwd) = axes_for(&car.up, ppose.yaw);
		let subject = camera::Subject { pos: ppose.pos, right, up, fwd, vel: car.vel };
		let mut eye = [0.0f32; 3];
		let mut target = subject.above(10.0);
		let mut view_up = [0.0f32, 1.0, 0.0];
		let mut driver_view = false;
		if racers[0].rules.phase == RaceRules::FINISHED {
			eye = *finish_eye.get_or_insert_with(|| {
				let at = track.road.chunks[(car.chunk + 3).rem_euclid(n) as usize].pos;
				[at[0], at[1] + 40.0, at[2]]
			});
			target = subject.above(20.0);
		} else if matches!(racers[0].rules.phase, RaceRules::TIME_UP | RaceRules::TOTAL_LOSS) {
			// 0x43bc20, 0x43bd60: from where mode 1 is, round the car once in 8 s.
			let round = std::f32::consts::TAU * orbit / 8.0;
			cam.fixed(&subject, 25.0, [52.5 * round.sin(), -52.5 * round.cos()], frame_dt);
			orbit += frame_dt;
			eye = cam.eye;
		} else if phase0 == RaceRules::RACING && keyispressed(b'3' as i32) {
			// Mode 4, from ahead of the car.
			cam.fixed(&subject, 20.0, [0.0, 75.0], frame_dt);
			eye = cam.eye;
		} else if camera == 2 || camera == 3 {
			let dir = if camera == 2 { &right } else { &fwd };
			for i in 0..3 {
				eye[i] = ppose.pos[i] + dir[i] * 45.0 + up[i] * 12.0;
				target[i] = ppose.pos[i] + up[i] * 6.0;
			}
		} else if camera == 1 {
			// View 3: fixed in the car, which is not drawn, and leaning with it.
			driver_view = true;
			view_up = up;
			eye = camera::Follow::place(&subject, [0.0, 12.0], 15.5);
			for i in 0..3 {
				target[i] = eye[i] + fwd[i] * 50.0;
			}
		} else {
			match camera {
				5 => cam.fixed(&subject, 30.0, [0.0, -80.0], frame_dt),
				_ => {
					cam.set_view(if camera == 0 { opt.car + 5 } else { camera });
					cam.chase(&subject, frame_dt);
				}
			}
			eye = cam.eye;
		}

		if fast.is_some() {
			undrawn = (undrawn + 1) % 60;
			if undrawn != 0 {
				continue;
			}
		}
		let Some((w, h)) = sys_gl_begin_frame() else { break };
		let aspect = w as f32 / h as f32;
		gl_perspective(camera::vertical_fov(fov, aspect), aspect, camera::near_plane(fov), camera::FAR);
		glEnable(GL_DEPTH_TEST);
		glDepthFunc(GL_LEQUAL);
		// The original sets no cull mode: Direct3D's default drops the faces that turn
		// counterclockwise on the screen.
		glEnable(GL_CULL_FACE);
		glFrontFace(GL_CW);
		glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_MODULATE as GLint);
		gl_look_at_up(&eye, &target, &view_up);
		r.eye = eye;
		sound.listen(&eye, &target);
		// FUN_00457040, over all there is; the dashboard is nearer than it starts.
		if fog {
			glEnable(GL_FOG);
			glFogi(GL_FOG_MODE, GL_LINEAR as GLint);
			glFogfv(GL_FOG_COLOR, [180.0 / 255.0, 180.0 / 255.0, 200.0 / 255.0, 1.0f32].as_ptr());
			glFogf(GL_FOG_START, 3.5);
			glFogf(GL_FOG_END, 1000.0);
		}
		if let Some(sky) = sky
			&& !sky.is_empty()
			&& let Some(m) = meshes.get(&sky[0].mesh)
		{
			glPushMatrix();
			glTranslatef(eye[0], eye[1], eye[2]);
			glScalef(10.0, 4.0, 10.0);
			glDepthMask(GL_FALSE);
			r.draw_mesh(&m, textures.get(&sky[0].texture), None);
			glDepthMask(GL_TRUE);
			glPopMatrix();
		}
		let c = if car.chunk < 0 { 0 } else { car.chunk };
		// game.ini [OPTIONS] visiblechunks, the way the camera looks (FUN_0044df70).
		let first = {
			let here = world.nearest_chunk(eye[0], eye[2], c).clamp(0, n - 1);
			let from = here.min((n - 2).max(0));
			let a = &track.road.chunks[from as usize].pos;
			let b = &track.road.chunks[((from + 1) % n) as usize].pos;
			let (mut dot, mut road, mut view) = (0.0f32, 0.0f32, 0.0f32);
			for i in 0..3 {
				let (along, look) = (b[i] - a[i], target[i] - eye[i]);
				dot += along * look;
				road += along * along;
				view += look * look;
			}
			camera::first_chunk(here, dot / (road * view).sqrt().max(1e-6), n, visible)
		};
		let seen = |chunk: i32| camera::chunk_visible(chunk, first, n, visible);
		for k in 0..=visible.min(n - 1) {
			r.draw_chunk_batched(&track.road.chunks[((first + k) % n) as usize], &road_tex);
		}
		r.flush_chunk_batch(&road_tex);
		r.begin_objects();
		for (oi, o) in track.objects.iter().enumerate() {
			if (police_on && (o.r#type == 9 || o.r#type == 28)) || o.r#type == 25 || loose.loose(oi) {
				continue; // drawn as cars, as pick-ups, and where they were knocked to
			}
			if !seen(o.chunk) {
				continue;
			}
			let Some(frames) = track.animation(&o.animation) else { continue };
			if frames.is_empty() {
				continue;
			}
			// Animated objects (type 12) and traffic lights (type 4) step through their
			// animation's frames in time, and a car-shaped object (9/28, only reached
			// with the police off) shows its body; every other object's animation is
			// its parts drawn together (a scripted bin's back panel plus its body).
			let single: Option<usize> = if let Some(a) = animated.get(&oi) {
				Some(a.frames[a.step].0.clamp(0, frames.len() as i32 - 1) as usize)
			} else if o.r#type == 4 {
				Some(LIGHT_CYCLE[light_step].0.min(frames.len() as i32 - 1) as usize)
			} else if o.r#type == 12 || o.r#type == 9 || o.r#type == 28 {
				Some(0)
			} else {
				None
			};
			if let Some(fi) = single {
				if let Some(m) = meshes.get(&frames[fi].mesh) {
					r.object_mesh(textures.get(&frames[fi].texture), &m, o.pos, o.rot);
				}
			} else {
				for fr in frames {
					if let Some(m) = meshes.get(&fr.mesh) {
						r.object_mesh(textures.get(&fr.texture), &m, o.pos, o.rot);
					}
				}
			}
		}
		r.flush_objects();
		// The cars' shadows (gfx_shdw.cpp), blended SRCALPHA, INVSRCALPHA, on the square
		// under the body's box, each corner dropped onto the ground.
		if alpha_on {
			glDepthMask(GL_FALSE);
			glEnable(GL_BLEND);
			glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
			for rc in &racers {
				if !seen(rc.car.chunk) || rc.hidden {
					continue;
				}
				// 0x443710: the player's is plain half black (FUN_00443770), the others'
				// s_shadow (FUN_00443ef0), only within 6 chunks of the player and as
				// strong as the car's light is bright.
				if rc.player {
					glDisable(GL_TEXTURE_2D);
					glDisable(GL_ALPHA_TEST);
					glColor4ub(0, 0, 0, 128);
				} else {
					let d = ((rc.car.chunk - c) % n + n) % n;
					if (d >= 6 && d <= n - 6) || shadow_tex == 0 {
						continue;
					}
					r.bind(shadow_tex);
					glDisable(GL_ALPHA_TEST); // bind's colour-key test would drop the half-dark
					let l = (rc.light.iter().sum::<f32>() / (3.0 * 255.0)).clamp(0.0, 1.0);
					glColor4f(l, l, l, l);
				}
				let Some(b) = &rc.model.body else { continue };
				let pose = rc.pose(alpha);
				let (right, _up, fwd) = axes_for(&rc.car.up, pose.yaw);
				let corner = [[b.min[0], b.min[2]], [b.min[0], b.max[2]], [b.max[0], b.max[2]], [b.max[0], b.min[2]]];
				const UV: [[f32; 2]; 4] = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
				glBegin(GL_TRIANGLE_FAN);
				for k in 0..4 {
					let x = pose.pos[0] + right[0] * corner[k][0] + fwd[0] * corner[k][1];
					let z = pose.pos[2] + right[2] * corner[k][0] + fwd[2] * corner[k][1];
					let y = world.ground(x, z, pose.pos[1] + 20.0, rc.car.chunk).map_or(pose.pos[1], |g| g.y);
					glTexCoord2f(UV[k][0], UV[k][1]);
					glVertex3f(x, y + 1.0, z);
				}
				glEnd();
			}
			glColor4f(1.0, 1.0, 1.0, 1.0);
			glDisable(GL_BLEND);
			glDepthMask(GL_TRUE);
		}
		for rc in &racers {
			// The driver's view hides the player's car (FUN_004390d0, its +0x54).
			if seen(rc.car.chunk) && !rc.hidden && !(driver_view && rc.player) {
				let mut tint = [0.0f32; 4];
				for k in 0..3 {
					tint[k] = (rc.light[k] + track.info.ambient[k] as f32).min(255.0) / 255.0;
				}
				tint[3] = 1.0;
				let pose = rc.pose(alpha);
				draw_car(
					&r,
					&rc.car,
					&rc.model,
					rc.damage <= rc.damage_model.window as f32,
					rc.phase,
					Some(&tint),
					pose,
				);
				draw_pieces(&r, rc, pose);
			}
		}
		loose.draw(&r, first + visible / 2 + 1, n, visible / 2 + 1, &track);
		for v in &vehicles {
			if !v.active {
				continue;
			}
			let path = &paths[v.path];
			let (p, yaw) = path.at(v.f.min(1.0));
			if path.r#type == Path::RANDOM_TRAFFIC {
				let mut shown = Car { pos: p, yaw, ..Default::default() };
				if let Some(g) = world.ground(p[0], p[2], p[1] + 30.0, world.nearest_chunk(p[0], p[2], c)) {
					shown.pos[1] = g.y;
				}
				draw_car(&r, &shown, &v.model, true, 0, None, CarPose::of(&shown));
				continue;
			}
			let Some(mesh) = &v.mesh else { continue };
			glPushMatrix();
			glTranslatef(p[0], p[1], p[2]);
			gl_rotate(yaw * 180.0 / PI, 0.0, 1.0, 0.0);
			r.draw_mesh(mesh, v.tex, None);
			if let Some((tail, tex)) = &v.tail {
				glPushMatrix();
				glTranslatef(0.026, 7.06, -77.584); // 0x463a87
				gl_rotate(clock * 1440.0, 1.0, 0.0, 0.0);
				r.draw_mesh(tail, *tex, None);
				glPopMatrix();
			}
			if let Some(rotor) = &v.rotor {
				gl_rotate(clock * 1440.0, 0.0, 1.0, 0.0);
				r.draw_mesh(rotor, v.rotor_tex, None);
			}
			glPopMatrix();
		}
		for b in &debris {
			glPushMatrix();
			glTranslatef(b.pos[0], b.pos[1], b.pos[2]);
			gl_rotate(b.yaw * 180.0 / PI + b.def.rot[1], 0.0, 1.0, 0.0);
			gl_rotate(b.def.rot[0], 1.0, 0.0, 0.0);
			gl_rotate(b.def.rot[2], 0.0, 0.0, 1.0);
			r.draw_mesh(&b.mesh, b.tex, None);
			glPopMatrix();
		}
		{
			let mut f = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
			let mut cr = [f[2], 0.0, -f[0]];
			let l = (cr[0] * cr[0] + cr[2] * cr[2]).sqrt();
			if l > 0.0 {
				cr[0] /= l;
				cr[2] /= l;
			}
			let fl = (f[0] * f[0] + f[1] * f[1] + f[2] * f[2]).sqrt();
			let mut cu = [0.0f32, 1.0, 0.0];
			if fl > 0.0 {
				for x in f.iter_mut() {
					*x /= fl;
				}
				cu[0] = cr[1] * f[2] - cr[2] * f[1];
				cu[1] = cr[2] * f[0] - cr[0] * f[2];
				cu[2] = cr[0] * f[1] - cr[1] * f[0];
				if cu[1] < 0.0 {
					for x in cu.iter_mut() {
						*x = -*x;
					}
				}
			}
			fx.draw(&r, &cr, &cu, clock);
			// The lights' glows (car_whl.cpp): frames 3 (front) and 4 (back) of a car's
			// animation at its light_positions, both sides, brighter the more they face
			// the camera, turning as they brighten; blended as a soft add (ONE,
			// ONE_MINUS_SRC_COLOR). Gone with the lights' damage. A chasing police car's
			// blue lights turn on its roof.
			glDepthMask(GL_FALSE);
			glEnable(GL_BLEND);
			glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_COLOR);
			for rc in &racers {
				let d = ((rc.car.chunk - c) % n + n) % n;
				if (d > 12 && d < n - 12) || rc.hidden {
					continue;
				}
				let pose = rc.pose(alpha);
				// The lamps and beacons are on the body.
				let ((rr, uu, ff), origin, _) =
					rc.car.body_pose(axes_for(&rc.car.up, pose.yaw), pose.pos, pose.suspension);
				let dot = f[0] * ff[0] + f[1] * ff[1] + f[2] * ff[2];
				let glow = |frame: usize, at: &[f32; 3], bright: f32| {
					if bright <= 0.0 || frame >= rc.model.frames.len() {
						return;
					}
					let Some(m) = &rc.model.frames[frame].0 else { return };
					let mut side = -1;
					while side <= 1 {
						glPushMatrix();
						gl_mult_world(&rr, &uu, &ff, &origin);
						glTranslatef(at[0] * side as f32, at[1], at[2]);
						gl_rotate(bright * 1500.0 * 360.0 / 1024.0, 0.0, 0.0, 1.0);
						glScalef(bright, bright, bright);
						r.draw_mesh(m, rc.model.frames[frame].1, None);
						glPopMatrix();
						side += 2;
					}
				};
				if rc.damage <= rc.damage_model.lights as f32 {
					glow(3, &rc.car.spec.light_front, 0.0f32.max(((0.0f32.min(dot)).abs() - 0.6) * 3.5));
					let rear = 0.0f32.max(((0.0f32.min(-dot)).abs() - 0.6) * 3.5);
					glow(4, &rc.car.spec.light_rear, rear);
					// Drawn again, so brighter: the player's while braking or reversing
					// (0x46f317, FUN_00436850), traffic's always (0x415e03).
					if rc.traffic || rc.player && player_in.brake > 0.5 {
						glow(4, &rc.car.spec.light_rear, rear);
					}
				}
				// The beacons flash in every state but traffic-like, after giving up
				// (FUN_00436dc0's state != 25), and not on a car still waiting beside the
				// road (0x407352).
				if rc.police != Racer::NONE
					&& rc.police != Racer::GAVE_UP
					&& (rc.police != Racer::WAITING || rc.supercop)
					&& let Some(beacon) = &beacon
				{
					// Both beacons turn the same way at 6000/1024 turns a second (the
					// left starting half a turn ahead), and each flashes by the dot of
					// the camera direction with its own turned forward (car_whl.cpp).
					let fr = f[0] * rr[0] + f[1] * rr[1] + f[2] * rr[2];
					let spin = clock * 6000.0 * 360.0 / 1024.0;
					let mut side = -1;
					while side <= 1 {
						// FUN_00436b90: one start for both, the left half a turn on.
						let phase = (rc.entry as f32 * 197.0) % 360.0 + if side < 0 { 180.0 } else { 0.0 };
						let th = (spin + phase) * PI / 180.0;
						let bdot = th.sin() * fr + th.cos() * dot;
						let sc = 0.0f32.max((bdot.abs() - 0.6) * 12.0);
						if sc > 0.0 {
							glPushMatrix();
							gl_mult_world(&rr, &uu, &ff, &origin);
							glTranslatef(3.2 * side as f32, 15.0, -2.8);
							gl_rotate(spin + phase, 0.0, 1.0, 0.0);
							glScalef(sc, sc, sc);
							r.draw_mesh(beacon, beacon_tex, None);
							glPopMatrix();
						}
						side += 2;
					}
				}
			}
			glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
			glDisable(GL_BLEND);
			glDepthMask(GL_TRUE);
		}
		// The pick-ups turn (OnInit: anglespeed 600, in 1024ths of a turn a second) and
		// pulse (OnFramecall: 1 + 0.3 sin(pi t)); taken, they shrink away. All are drawn translucent (shademode 1: SRCALPHA blend, no
		// depth write), from their vertex alpha.
		glEnable(GL_BLEND);
		glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
		glDepthMask(GL_FALSE);
		for b in &bonuses {
			let obj = &track.objects[b.obj];
			let Some(mesh) = &b.mesh else { continue };
			if b.state == Bonus::GONE || !seen(obj.chunk) {
				continue;
			}
			let prefix: String = obj.animation.chars().take(7).collect();
			let size = b.scale(if equal_ci(&prefix, "pw_1pts") { 0.2 } else { 0.3 }, clock);
			if size < 0.01 {
				continue;
			}
			glPushMatrix();
			glTranslatef(obj.pos[0], obj.pos[1], obj.pos[2]);
			gl_rotate(obj.rot[1] + clock * 600.0 * 360.0 / 1024.0, 0.0, 1.0, 0.0);
			gl_rotate(obj.rot[0], 1.0, 0.0, 0.0);
			gl_rotate(obj.rot[2], 0.0, 0.0, 1.0);
			glScalef(size, size, size);
			r.draw_mesh_blended(mesh, b.tex, None);
			glPopMatrix();
		}
		glDepthMask(GL_TRUE);
		glDisable(GL_BLEND);
		glDisable(GL_CULL_FACE);
		glDisable(GL_FOG);
		hud.turbo = turbo;
		hud.damage = racers[0].damage;
		hud.time_limit = time_limit;
		let position = position_of(&racers, 0, &track);
		hud.draw(&r, &racers[0].rules, &racers[0].car, position, field_size, if comm_on { Some(&comm) } else { None });
		sys_gl_end_frame();
	}
	sound.stop();
	if let Some(res) = result.as_deref_mut() {
		res.tune = tune;
		res.money = money;
		res.turbo = turbo;
	}
	if trace {
		for i in 0..field_size as usize {
			let rc = &racers[i];
			println!(
				"racer {} (car {}): chunk {}, progress {:.0}, {:.0} km/h{}",
				i,
				rc.entry,
				rc.car.chunk,
				rc.rules.progress,
				rc.car.speed_kmh(),
				if rc.player { " (player)" } else { "" }
			);
		}
	}
	let rules = &racers[0].rules;
	if let Some(res) = result.as_deref_mut() {
		res.finished = rules.phase == RaceRules::FINISHED;
		res.time_up = rules.phase == RaceRules::TIME_UP;
		// 0x44b2b4: [PLAYER] total_loss is written from 1000 damage up, however it ends.
		res.total_loss = racers[0].damage >= 1000.0;
		res.quit = matches!(rules.phase, RaceRules::COUNTDOWN | RaceRules::RACING);
		res.lap_times = rules.lap_times.clone();
		res.order.clear();
		let distance = rules.distance().max(1) as f32;
		for i in 0..field_size as usize {
			let rc = &racers[i];
			// Not there yet: the time its pace so far would take.
			let time = if rc.rules.phase == RaceRules::FINISHED {
				rc.rules.time
			} else {
				rules.time * distance / rc.rules.progress.max(1.0) + 0.01 * i as f32
			};
			res.order.push(RaceResultEntry { car: rc.entry, time, player: rc.player });
		}
		res.order.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
		for k in 0..res.order.len() {
			if res.order[k].player {
				res.position = k as i32 + 1;
			}
		}
	}
	print!(
		"race: {}, position {} of {}, time {}",
		if rules.phase == RaceRules::FINISHED { "finished" } else { "not finished" },
		position_of(&racers, 0, &track),
		field_size,
		format_time(rules.time)
	);
	for i in 0..rules.lap_times.len() {
		print!("{} lap {} {}", if i != 0 { "," } else { ";" }, i + 1, format_time(rules.lap_times[i]));
	}
	println!();
	0
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_tyres_slip_as_the_wheels_turn() {
		let rolling = |speed: f32, wheels: f32| {
			let mut car = Car { vel: [0.0, 0.0, speed], ..Default::default() };
			car.wheel_speed = [wheels / car.spec.wheel_radius * UNITS; 2];
			car
		};
		assert_eq!(slip_level(&rolling(30.0, 30.0)), 0);
		// Wheelspin, and the wheels locked by the handbrake.
		assert_eq!(slip_level(&rolling(2.0, 7.5)), 5);
		assert_eq!(slip_level(&rolling(20.0, 0.0)), 10);
		// Sideways counts half; in the air nothing does.
		let mut car = rolling(0.0, 0.0);
		car.vel[0] = 7.0;
		assert_eq!(slip_level(&car), 3);
		car.airborne = true;
		assert_eq!(slip_level(&car), 0);
	}

	/// "The player has been corrected." (0x5a1fd4), like the rivals and the police.
	#[test]
	fn a_wild_spin_is_corrected_for_all_but_traffic() {
		for (player, traffic) in [(true, false), (false, false), (false, true)] {
			let mut rc = Racer { player, traffic, ..Default::default() };
			rc.car.yaw_rate = 9.0;
			assert!((0..100).all(|_| !rc.spins_wildly(0.02)));
			rc.car.yaw_rate = -11.0;
			assert!((0..12).all(|_| !rc.spins_wildly(0.02)));
			assert_eq!(rc.spins_wildly(0.02), !traffic);
			// It counts anew.
			assert!(!rc.spins_wildly(0.02));
		}
	}

	#[test]
	fn a_slow_frame_counts_for_a_tenth_of_a_second_at_most() {
		assert!((smooth_frame(&[0.02; 4]) - 0.02).abs() < 1e-6);
		assert!((smooth_frame(&[0.06, 0.02, 0.02, 0.02]) - 0.04).abs() < 1e-6);
		assert_eq!(smooth_frame(&[2.0, 0.02, 0.02, 0.02]), 0.1);
	}

	#[test]
	fn a_taken_pickup_is_gone_in_a_moment() {
		let mut b = Bonus { obj: 0, mesh: None, tex: 0, radius: 10.0, state: Bonus::WAITING, taken: 0.0 };
		assert!((b.scale(0.3, 0.5) - 1.3).abs() < 1e-5);
		(b.state, b.taken) = (Bonus::FADING, 0.5);
		assert!((b.scale(0.3, 0.5 + 1.0 / 30.0) - 1.3 * 0.6).abs() < 1e-4);
		assert!(b.scale(0.3, 0.8) < 0.02);
	}

	#[test]
	fn each_steering_key_ramps_by_itself() {
		let mut keys = [0.0; 2];
		let mut steer = 0.0;
		for _ in 0..25 {
			steer = steer_ramp(&mut keys, false, true, 0.01);
		}
		assert!((steer - 0.5).abs() < 1e-4);
		for _ in 0..100 {
			steer = steer_ramp(&mut keys, false, true, 0.01);
		}
		assert_eq!(steer, 1.0);
		for _ in 0..25 {
			steer = steer_ramp(&mut keys, true, false, 0.01);
		}
		assert!(steer.abs() < 1e-4, "{steer}");
	}

	#[test]
	fn the_pedals_climb_and_drop_at_once() {
		let mut p = [0.0; 2];
		let [t, b] = pedal_ramp(&mut p, true, true, 0.1);
		assert!((t - 0.3).abs() < 1e-6 && (b - 0.32).abs() < 1e-6);
		for _ in 0..10 {
			pedal_ramp(&mut p, true, true, 0.1);
		}
		assert_eq!(p, [1.0, 1.0]);
		assert_eq!(pedal_ramp(&mut p, false, true, 0.01), [0.0, 1.0]);
	}

	#[test]
	fn pedals_of_a_joypad_and_a_wheel() {
		assert_eq!(pad_pedals(1, 0.5, 0.6), (0.0, 1.0));
		assert_eq!(pad_pedals(3, 0.75, 0.25), (0.5, 0.0));
		assert_eq!(pad_pedals(3, 0.25, 0.75), (0.0, 0.5));
	}
}

#[cfg(test)]
mod hud_tests {
	use super::*;

	#[test]
	fn times_are_cut_to_tenths() {
		assert_eq!(format_time(0.0), "00:00:0");
		assert_eq!(format_time(59.99), "00:59:9");
		assert_eq!(format_time(83.25), "01:23:2");
		assert_eq!(format_time(-1.0), "00:00:0");
	}

	#[test]
	fn faces_fly_in_one_by_one() {
		assert_eq!(face_flight(0, 0.0), Some(0.0));
		assert_eq!(face_flight(0, 1.2), Some(1.0));
		assert_eq!(face_flight(1, 1.39), None);
		assert!((face_flight(1, 1.7).unwrap() - 0.5).abs() < 1e-3);
		assert_eq!(face_flight(5, 9.0), Some(1.0));
	}

	#[test]
	fn passing_names_the_racer_next_to_the_player() {
		assert_eq!(passing(2, 2), None);
		assert_eq!(passing(2, 3), Some((2, "passing")));
		assert_eq!(passing(4, 2), Some((3, "passed")));
	}

	#[test]
	fn every_opponent_has_manners() {
		let mut ini = IniFile::default();
		let path = find_file_ci(&crate::res::archive::test_data(), "opponent.ini");
		if path.is_empty() || !ini.load(&path) {
			return;
		}
		// As the file has them: the fourth is a NORMAL driver in the easy league too.
		let corners = |league| [0, 1, 2, 3].map(|n| 1.0 / manners(&ini, n, league, 2).corner);
		let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01);
		assert!(near(corners(0), [15.0, 15.0, 15.0, 17.0]));
		assert!(near(corners(1), [17.0; 4]));
		assert_eq!(manners(&ini, 1, 0, 2).target_pos, [0, -1, 0, -1, -1, 0, -1, 0, -1, -1]);
	}

	#[test]
	fn every_car_has_an_engine_sound_and_a_mass() {
		let dir = crate::res::archive::test_data();
		let mut ini = IniFile::default();
		let path = find_file_ci(&dir, "car_snd.ini");
		if path.is_empty() || !ini.load(&path) {
			return;
		}
		for league in 0..3 {
			for i in 0..6 {
				let mut c = CarSpec::default();
				assert_eq!(c.load(&dir, &format!("league{league}"), i, 0, 0, 0, 0), "");
				assert!(!ini.get(&format!("Car{}", c.r#type), "GearA").is_empty(), "{}", c.name);
				assert_eq!(c.knock_mass, 600.0);
			}
		}
		let mut truck = CarSpec::default();
		assert_eq!(truck.load(&dir, "traffic", 3, 0, 0, 0, 0), "");
		assert_eq!(truck.knock_mass, 6000.0);
	}

	#[test]
	fn a_knock_off_the_middle_turns_the_cars() {
		let at = |x: f32, z: f32, v: f32| Car { pos: [x, 0.0, z], vel: [0.0, 0.0, v], ..Default::default() };
		let momentum = |a: &Car, b: &Car, mb: f32| a.vel[2] * a.spec.mass + b.vel[2] * mb;
		// Straight on: no turning.
		let (mut a, mut b) = (at(0.0, 0.0, 20.0), at(0.0, 35.0, 0.0));
		let before = momentum(&a, &b, b.spec.mass);
		assert!(collide(&mut a, &mut b, [false; 2]) > 19.0);
		assert!((momentum(&a, &b, b.spec.mass) - before).abs() < 1.0);
		assert_eq!((a.yaw_rate, b.yaw_rate), (0.0, 0.0));
		// Off the middle: they turn, and the momentum about the origin stays.
		let (mut a, mut b) = (at(8.0, 0.0, 20.0), at(0.0, 35.0, 0.0));
		let spin = |c: &Car| {
			let (x, z) = (c.pos[0] / car::UNITS, c.pos[2] / car::UNITS);
			c.spec.mass * (z * c.vel[0] - x * c.vel[2]) + c.yaw_inertia() * c.yaw_rate
		};
		let (v, w) = (a.clone(), b.clone());
		collide(&mut a, &mut b, [false; 2]);
		// From where they are once pushed apart.
		let (pa, pb) = (a.pos, b.pos);
		let before = spin(&Car { pos: pa, ..v }) + spin(&Car { pos: pb, ..w });
		assert!((spin(&a) + spin(&b) - before).abs() < 5.0, "{} {}", spin(&a) + spin(&b), before);
		assert!(a.yaw_rate.abs() > 0.05 && b.yaw_rate.abs() > 0.05);
		// A truck hardly moves.
		let (mut a, mut b) = (at(0.0, 0.0, 20.0), at(0.0, 35.0, 0.0));
		b.spec.knock_mass = 6000.0;
		collide(&mut a, &mut b, [false, true]);
		assert!(b.vel[2] < 3.0 && a.vel[2] < 3.0);
	}

	/// A car's floor and roof are narrower than its sides; it must still lie on all four
	/// corners of each.
	#[test]
	fn a_body_lies_on_the_corners_of_its_floor_and_roof() {
		let mut body = crate::engine::mesh::Mesh::default();
		let rings = [(7.0, 0.0, 17.0), (9.0, 5.0, 24.0), (6.0, 14.0, 9.0)];
		for (x, y, z) in rings {
			for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
				body.vertices.push(crate::engine::mesh::MeshVertex { x: x * sx, y, z: z * sz, ..Default::default() });
			}
		}
		let points = CarModel { body: Some(body.into()), ..Default::default() }.corners();
		for (_, y, _) in rings {
			assert_eq!(points.iter().filter(|p| p[1] == y).count(), 4, "{y}: {points:?}");
		}
	}

	#[test]
	fn a_knock_tilts_the_bodies() {
		let at = |x: f32, z: f32, v: [f32; 3]| {
			let mut c = Car { pos: [x, 0.0, z], vel: v, suspension: Some(Suspension::default()), ..Default::default() };
			c.spec.hull = Some(([-8.0, 0.0, -20.0], [8.0, 12.0, 20.0]));
			c.spec.mass_centre = [0.0, -11.0, 0.0];
			c.spec.bumpers = Some([6.0; 4]);
			c
		};
		// Struck from the left: its left side comes up. The one that struck leans the other way.
		let (mut a, mut b) = (at(0.0, 0.0, [5.0, 0.0, 0.0]), at(21.0, 0.0, [0.0; 3]));
		collide(&mut a, &mut b, [false; 2]);
		let (sa, sb) = (a.suspension.unwrap(), b.suspension.unwrap());
		assert!(sb.roll_rate > 0.5 && sa.roll_rate < -0.5, "{} {}", sa.roll_rate, sb.roll_rate);
		assert!(sb.pitch_rate.abs() < 0.01);
		// They part where they touch; no energy is made.
		assert!(b.speed_at([-1.0, 1.3])[0] >= a.speed_at([1.0, 1.3])[0] - 0.001);
		assert!((a.vel[0] + b.vel[0] - 5.0).abs() < 0.01 && a.vel[0] > b.vel[0]);
		// From behind: the nose goes down.
		let (mut a, mut b) = (at(0.0, 0.0, [0.0, 0.0, 5.0]), at(0.0, 48.0, [0.0; 3]));
		collide(&mut a, &mut b, [false; 2]);
		assert!(b.suspension.unwrap().pitch_rate < -0.1 && b.suspension.unwrap().roll_rate.abs() < 0.01);
	}

	#[test]
	fn overlay_units() {
		let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1;
		assert!(near(element_at(-1.0, 1.0), (0.0, 0.0)));
		assert!(near(element_at(-0.4, 0.5), (193.9, 121.2)));
	}
}
