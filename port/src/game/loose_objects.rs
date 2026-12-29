//! The stage's loose objects (tob_main.cpp): the original makes them Ipion bodies
//! (FUN_004a79d0: mass, friction, elasticity) that the cars knock about. The port gives each
//! a circle on the ground that slides, spins, bounces, tips over and knocks into the others.
//!
//!   type  2 pilon               10 kg, friction 1.0, elasticity 0.6, sound PION_HIT_CAR
//!         3 road works sign     50 kg, 0.9, 0.2, sound PAAL_HIT_CAR
//!         7 radar trap         150 kg, 0.9, 0.2, sound PAAL_HIT_CAR
//!        10 police blockade   2000 kg, 1.4, 0.2
//!        18 lamp post         2000 kg, 0.9, 0, hinged at its foot: it only falls over
//!        19 rubbish bin       2000 kg, 0.9, 0.2
//!        20 mailbox            500 kg, 0.9, 0.2
//!        21 light obstacle     400 kg, 0.9, 0.2
//!        22 paper               10 kg, 0.9, 0.2, sound PION_HIT_CAR
//!        29 scripted          bonus.dso OnInit_<animation>: InitPhysics(mass, friction,
//!                             elasticity, unmovable); without it, no physics

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::engine::collision::{CollisionWorld, Pole};
use crate::engine::mesh::Mesh;
use crate::engine::render::{Renderer, gl_rotate};
use crate::engine::texture::TextureManager;
use crate::game::car::Car;
use crate::game::track::{MeshCache, Track};
use crate::platform::gl::*;
use crate::res::archive::{latin1, read_file_ci};

#[derive(Clone)]
pub struct LooseObject {
	/// Its index in the track's objects.
	pub obj: usize,
	/// The animation's parts (mesh, texture): scripted objects are built from several
	/// models at once (a bin is a flat back panel plus its body; rubbish bags are two
	/// bags), so all of them are drawn, under the same transform.
	pub parts: Vec<(Rc<Mesh>, u32)>,
	/// The union of the parts' bounds, in the model's own coordinates.
	pub min: [f32; 3],
	pub max: [f32; 3],
	pub mass: f32,
	pub friction: f32,
	pub elasticity: f32,
	pub hinged: bool,
	/// InitPhysics' unmovable flag: it has a physics body cars bounce off, but it
	/// itself never moves (the parked truck and the big boxes).
	pub unmovable: bool,
	pub sound: Option<&'static str>,
	/// A scripted one's sample: when knocked, or all the while.
	pub sound3d: String,
	pub sound3d_loops: bool,
	/// Game units.
	pub radius: f32,
	pub height: f32,
	pub pos: [f32; 3],
	/// m/s
	pub vel: [f32; 3],
	/// Degrees, degrees/s, on top of its own rotation.
	pub yaw: f32,
	pub spin: f32,
	/// Degrees about a level axis.
	pub tilt: f32,
	pub tilt_rate: f32,
	pub tilt_axis: [f32; 2],
	pub moving: bool,
	/// Turns about the vertical only.
	pub upright: bool,
	/// It hangs by its origin.
	pub hangs: Option<Swing>,
	/// Knocked since it was last at rest: its sound and its particles came with the first
	/// knock (0x4544c0 leaves states 1 to 3 alone).
	pub burst: bool,
	/// It has just come to lie on the ground (cleared by the race).
	pub fell: bool,
	pub chunk: i32,
}

impl Default for LooseObject {
	fn default() -> Self {
		LooseObject {
			obj: 0,
			parts: Vec::new(),
			min: [0.0; 3],
			max: [0.0; 3],
			mass: 100.0,
			friction: 1.0,
			elasticity: 0.2,
			hinged: false,
			unmovable: false,
			sound: None,
			sound3d: String::new(),
			sound3d_loops: false,
			radius: 5.0,
			height: 0.0,
			pos: [0.0; 3],
			vel: [0.0; 3],
			yaw: 0.0,
			spin: 0.0,
			tilt: 0.0,
			tilt_rate: 0.0,
			tilt_axis: [1.0, 0.0],
			moving: false,
			upright: false,
			hangs: None,
			burst: false,
			fell: false,
			chunk: 0,
		}
	}
}

#[derive(Default)]
pub struct LooseObjects {
	pub list: Vec<LooseObject>,
	/// The track object's index -> its place in list.
	index: BTreeMap<usize, usize>,
}

/// What hangs swings as a pendulum about its origin.
#[derive(Clone, Copy, Debug, Default)]
pub struct Swing {
	/// The bounds, across, of its low end (the container on its cable).
	min: [f32; 2],
	max: [f32; 2],
	/// How far its low end is out, radians, along x and z; and radians/s.
	out: [f32; 2],
	rate: [f32; 2],
}

impl Swing {
	/// How far below the origin its centre of mass is, of the whole length: that of a cable
	/// spreading to a container, as the hull round them has it.
	const CENTRE: f32 = 0.75;
	/// How tall the low end is, that cars run into.
	const LOW: f32 = 34.0;

	fn update(&mut self, dt: f32, length: f32) {
		for k in 0..2 {
			// Ipion's damping, 0.6 (0x4a9130).
			self.rate[k] -= (9.81 / (length * Self::CENTRE) * self.out[k].sin() + 0.6 * self.rate[k]) * dt;
			self.out[k] += self.rate[k] * dt;
		}
	}

	fn still(&self) -> bool {
		self.out[0].hypot(self.out[1]) < 1e-3 && self.rate[0].hypot(self.rate[1]) < 1e-3
	}
}

#[derive(Clone)]
struct ScriptPhysics {
	mass: f32,
	friction: f32,
	elasticity: f32,
	/// InitPhysics' fourth argument: an unmovable core (cars bounce off it).
	unmovable: bool,
	sound: String,
	sound_loops: bool,
	hangs: bool,
	upright: bool,
}

fn lower(s: &str) -> String {
	s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

fn max(a: f32, b: f32) -> f32 {
	if a < b { b } else { a }
}

fn min(a: f32, b: f32) -> f32 {
	if b < a { b } else { a }
}

/// bonus.dso is compiled DaviScript. Each scripted object's OnInit_<animation> pushes its
/// InitPhysics arguments as double literals (the bytes 03 01 01 00 01 and the double) plus
/// an int literal (03 01 02 00 02 and the i32: the unmovable flag), then calls
/// CScriptedObject's method 3 (3c 03 00) — or, for the two containers, method 1 with the
/// same argument shape. Those then get a constraint: method 5 with a 1 hangs one by its origin,
/// method 7 lets the other turn about the vertical only (0x4751d0, 0x475430). A string literal (03 01 03 00 03, a u16 length and the text) names
/// the sound.ini sample of its InitSound3D: heard when it is knocked, or all the while when
/// its OnFramecall does anything (the barrel organ's). Only that much is read here.
fn read_scripted(dir: &str) -> BTreeMap<String, ScriptPhysics> {
	let mut out = BTreeMap::new();
	let Some(d) = read_file_ci(dir, "Bonus.dso") else {
		return out;
	};
	const LIT: [u8; 5] = [0x03, 0x01, 0x01, 0x00, 0x01];
	const ILIT: [u8; 5] = [0x03, 0x01, 0x02, 0x00, 0x02];
	const STR: [u8; 5] = [0x03, 0x01, 0x03, 0x00, 0x03];
	const INIT: &[u8] = b"OnInit_";
	let starts_on = |p: usize| d[p] == b'O' && d[p + 1] == b'n' && d[p + 2].is_ascii_uppercase();
	let mut i = 0usize;
	while i + INIT.len() + 1 < d.len() {
		if &d[i..i + INIT.len()] != INIT {
			i += 1;
			continue;
		}
		let s = i + INIT.len();
		let mut e = s;
		while e < d.len() && d[e] != 0 {
			e += 1;
		}
		let name = lower(&latin1(&d[s..e]));
		let mut end = e;
		while end + 2 < d.len() && !starts_on(end) {
			end += 1;
		}
		// The literals pushed since the last method call, and the physics call itself
		// (method 3, or method 1 for the containers): (mass, friction, elasticity,
		// unmovable) are its first three doubles and the int before it.
		let mut pending: Vec<f32> = Vec::new();
		let mut pending_int: Option<i32> = None;
		let mut physics: Option<(f32, f32, f32, bool)> = None;
		let mut sound = String::new();
		let (mut hangs, mut upright) = (false, false);
		let mut k = e;
		while k + 13 <= end {
			if d[k..k + 5] == LIT {
				let mut b = [0u8; 8];
				b.copy_from_slice(&d[k + 5..k + 13]);
				pending.push(f64::from_le_bytes(b) as f32);
			}
			if d[k..k + 5] == ILIT && k + 9 <= end {
				pending_int = Some(i32::from_le_bytes([d[k + 5], d[k + 6], d[k + 7], d[k + 8]]));
			}
			if d[k..k + 5] == STR {
				let len = d[k + 5] as usize | (d[k + 6] as usize) << 8;
				if k + 7 + len <= end && sound.is_empty() {
					sound = latin1(&d[k + 7..k + 7 + len]);
				}
			}
			if d[k] == 0x3c && k + 2 < end && d[k + 2] == 0x00 {
				if physics.is_none() && (d[k + 1] == 3 || d[k + 1] == 1) && pending.len() >= 3 {
					physics = Some((pending[0], pending[1], pending[2], pending_int.unwrap_or(0) != 0));
				}
				hangs |= d[k + 1] == 5 && pending_int == Some(1);
				upright |= d[k + 1] == 7;
				pending.clear();
				pending_int = None;
			}
			k += 1;
		}
		// OnFramecall_<name>: more than the empty function's bytes.
		let mut loops = false;
		let mut fc: Vec<u8> = b"OnFramecall_".to_vec();
		fc.extend_from_slice(&d[s..e]);
		let mut k = end;
		while k + fc.len() < d.len() && k < end + 4096 {
			if d[k..k + fc.len()] == fc[..] {
				let f = k + fc.len();
				let mut g = f;
				while g + 2 < d.len() && !starts_on(g) {
					g += 1;
				}
				loops = g - f > 48;
				break;
			}
			k += 1;
		}
		if let Some((mass, friction, elasticity, unmovable)) = physics {
			let sound_loops = loops;
			out.insert(
				name,
				ScriptPhysics { mass, friction, elasticity, unmovable, sound, sound_loops, hangs, upright },
			);
		}
		i = e + 1;
	}
	out
}

fn rotate(v: &mut [f32; 3], deg: f32, x: f32, y: f32, z: f32) {
	let a = deg * 3.14159265f32 / 180.0;
	let c = a.cos();
	let s = a.sin();
	let t = 1.0 - c;
	let m: [f32; 9] = [
		t * x * x + c,
		t * x * y + s * z,
		t * x * z - s * y,
		t * x * y - s * z,
		t * y * y + c,
		t * y * z + s * x,
		t * x * z + s * y,
		t * y * z - s * x,
		t * z * z + c,
	];
	let mut r = [0f32; 3];
	for i in 0..3 {
		r[i] = m[i] * v[0] + m[3 + i] * v[1] + m[6 + i] * v[2];
	}
	*v = r;
}

/// The lowest and highest points of the object's bounds under its whole drawn
/// rotation (its own rotation, its spin yaw and its tilt), so ground contact can
/// be judged by the corner that actually touches: snapping by the origin alone
/// buries a tilted object's downhill end and floats the uphill end.
fn rotated_y_bounds(l: &LooseObject, rot: [f32; 3]) -> (f32, f32) {
	let mut lo = f32::MAX;
	let mut hi = f32::MIN;
	for x in [l.min[0], l.max[0]] {
		for y in [l.min[1], l.max[1]] {
			for z in [l.min[2], l.max[2]] {
				let mut p = [x, y, z];
				rotate(&mut p, rot[2], 0.0, 0.0, 1.0);
				rotate(&mut p, rot[0], 1.0, 0.0, 0.0);
				rotate(&mut p, rot[1] + l.yaw, 0.0, 1.0, 0.0);
				if l.tilt > 0.0 {
					rotate(&mut p, l.tilt, l.tilt_axis[0], 0.0, l.tilt_axis[1]);
				}
				lo = min(lo, p[1]);
				hi = max(hi, p[1]);
			}
		}
	}
	(lo, hi)
}

/// Two different elements of a slice, both mutable.
fn pair_mut<T>(v: &mut [T], i: usize, k: usize) -> (&mut T, &mut T) {
	if i < k {
		let (lo, hi) = v.split_at_mut(k);
		(&mut lo[i], &mut hi[0])
	} else {
		let (lo, hi) = v.split_at_mut(i);
		(&mut hi[0], &mut lo[k])
	}
}

/// A car running into the low end of what hangs: the speed they met at, 0 if they do not.
fn hit_hanging(l: &mut LooseObject, car: &mut Car, circles: &[[f32; 2]; 2], cr: f32, rot: &[f32; 3]) -> f32 {
	let Some(s) = &mut l.hangs else { return 0.0 };
	let length = -l.min[1];
	let bottom = l.pos[1] - length * l.tilt.to_radians().cos();
	if bottom > car.pos[1] + 15.0 || bottom + Swing::LOW < car.pos[1] {
		return 0.0;
	}
	let at = [l.pos[0] + s.out[0].sin() * length, l.pos[2] + s.out[1].sin() * length];
	let turn = rot[1] + l.yaw;
	for c in circles {
		let mut p = [c[0] - at[0], 0.0, c[1] - at[1]];
		rotate(&mut p, -turn, 0.0, 1.0, 0.0);
		let near = [p[0].clamp(s.min[0], s.max[0]), p[2].clamp(s.min[1], s.max[1])];
		let mut n = [near[0] - p[0], 0.0, near[1] - p[2]];
		let mut d = n[0].hypot(n[2]);
		if d >= cr {
			continue;
		}
		if d < 1e-3 {
			// Right under its middle: the way the car goes.
			n = [car.vel[0], 0.0, car.vel[2]];
			rotate(&mut n, -turn, 0.0, 1.0, 0.0);
			d = n[0].hypot(n[2]);
			if d < 1e-3 {
				continue;
			}
		}
		n = [n[0] / d, 0.0, n[2] / d];
		rotate(&mut n, turn, 0.0, 1.0, 0.0);
		let arm = length / 10.0;
		let rel = (s.rate[0] * arm - car.vel[0]) * n[0] + (s.rate[1] * arm - car.vel[2]) * n[2];
		if rel >= 0.0 {
			continue;
		}
		// At the end of its arm it weighs less than at its centre of mass.
		let m = l.mass * Swing::CENTRE * Swing::CENTRE;
		let j = -(1.0 + l.elasticity) * rel / (1.0 / car.spec.mass + 1.0 / m);
		car.vel[0] -= j / car.spec.mass * n[0];
		car.vel[2] -= j / car.spec.mass * n[2];
		s.rate[0] += j / m / arm * n[0];
		s.rate[1] += j / m / arm * n[2];
		let off = near[0] * n[2] - near[1] * n[0];
		l.spin += off.signum() * min(off.abs() / 50.0, 1.0) * min(j / m * 10.0, 180.0);
		l.moving = true;
		return -rel;
	}
	0.0
}

impl LooseObjects {
	pub fn build(&mut self, track: &Track, meshes: &mut MeshCache, textures: &TextureManager, dir: &str) {
		self.list.clear();
		self.index.clear();
		let scripted = read_scripted(dir);
		for (oi, o) in track.objects.iter().enumerate() {
			let mut l = LooseObject { obj: oi, ..Default::default() };
			match o.r#type {
				2 => {
					l.mass = 10.0;
					l.friction = 1.0;
					l.elasticity = 0.6;
					l.sound = Some("PION_HIT_CAR");
				}
				3 => {
					l.mass = 50.0;
					l.friction = 0.9;
					l.sound = Some("PAAL_HIT_CAR");
				}
				7 => {
					l.mass = 150.0;
					l.friction = 0.9;
					l.sound = Some("PAAL_HIT_CAR");
				}
				10 => {
					l.mass = 2000.0;
					l.friction = 1.4;
				}
				18 => {
					l.mass = 2000.0;
					l.friction = 0.9;
					l.elasticity = 0.0;
					l.hinged = true;
				}
				19 => {
					l.mass = 2000.0;
					l.friction = 0.9;
				}
				20 => {
					l.mass = 500.0;
					l.friction = 0.9;
				}
				21 => {
					l.mass = 400.0;
					l.friction = 0.9;
				}
				22 => {
					l.mass = 10.0;
					l.friction = 0.9;
					l.sound = Some("PION_HIT_CAR");
				}
				29 => {
					let Some(sp) = scripted.get(&lower(&o.animation)) else {
						continue;
					};
					l.mass = max(sp.mass, 1.0);
					l.friction = sp.friction;
					l.elasticity = sp.elasticity;
					l.unmovable = sp.unmovable;
					l.sound3d = sp.sound.clone();
					l.sound3d_loops = sp.sound_loops;
					l.upright = sp.upright;
					l.hangs = sp.hangs.then(Swing::default);
				}
				_ => continue,
			}
			let Some(f) = track.animation(&o.animation) else {
				continue;
			};
			if f.is_empty() {
				continue;
			}
			// Every part of the animation is drawn (see LooseObject::parts); the
			// footprint, height and bounds cover all of them together.
			let mut r2 = 0.0f32;
			// A lamp post by its foot: its arm is over the cars.
			let mut foot = 0.0f32;
			l.min = [f32::MAX; 3];
			l.max = [f32::MIN; 3];
			for fr in f {
				let Some(mesh) = meshes.get(&fr.mesh) else {
					continue;
				};
				for k in 0..3 {
					l.min[k] = min(l.min[k], mesh.min[k]);
					l.max[k] = max(l.max[k], mesh.max[k]);
				}
				for v in &mesh.vertices {
					let mut p = [v.x, v.y, v.z];
					rotate(&mut p, o.rot[2], 0.0, 0.0, 1.0);
					rotate(&mut p, o.rot[0], 1.0, 0.0, 0.0);
					r2 = max(r2, p[0] * p[0] + p[2] * p[2]);
					if p[1] < 15.0 {
						foot = max(foot, p[0] * p[0] + p[2] * p[2]);
					}
					l.height = max(l.height, p[1]);
				}
				l.parts.push((mesh, textures.get(&fr.texture)));
			}
			if l.parts.is_empty() {
				continue;
			}
			if l.hinged && foot > 0.0 {
				r2 = foot;
			}
			if let Some(s) = &mut l.hangs {
				(s.min, s.max) = ([f32::MAX; 2], [f32::MIN; 2]);
				let low = l.min[1] + Swing::LOW + 1.0;
				for v in l.parts.iter().flat_map(|(m, _)| &m.vertices).filter(|v| v.y < low) {
					for (k, x) in [v.x, v.z].into_iter().enumerate() {
						s.min[k] = min(s.min[k], x);
						s.max[k] = max(s.max[k], x);
					}
				}
			}
			// A circle round a long thing (a fence) reaches past it: take a little less.
			l.radius = max(2.0, r2.sqrt() * 0.8);
			l.pos = o.pos;
			l.chunk = o.chunk;
			self.index.insert(oi, self.list.len());
			self.list.push(l);
		}
	}

	/// The unmovable ones (the trucks with a ramp, the containers) are solid by their own
	/// shape: cars drive up the ramp and through.
	pub fn add_unmovable(&self, world: &mut CollisionWorld, track: &Track) {
		for l in self.list.iter().filter(|l| l.unmovable) {
			let o = &track.objects[l.obj];
			for (m, _) in &l.parts {
				world.add_mesh(m, &o.pos, &o.rot, o.chunk);
			}
		}
	}

	/// How many lamp posts lie on the road.
	pub fn down(&self) -> usize {
		self.list.iter().filter(|l| l.hinged && l.tilt >= 90.0).count()
	}

	/// The lamp posts that lie on the road. They stay bodies there, which nothing takes away:
	/// the wheels go over them.
	pub fn poles(&self) -> Vec<Pole> {
		(self.list.iter().filter(|l| l.hinged && l.tilt >= 90.0))
			.map(|l| {
				// The way it fell: its axis turns it from the upright.
				let [x, z] = l.tilt_axis;
				let to = [l.pos[0] - z * l.height, l.pos[1], l.pos[2] + x * l.height];
				Pole { from: l.pos, to, thick: 2.0 * min(l.radius, 1.0) }
			})
			.collect()
	}

	/// Whether the track's object `o` (its index) is a loose one.
	pub fn loose(&self, o: usize) -> bool {
		self.index.contains_key(&o)
	}

	pub fn find(&mut self, o: usize) -> Option<&mut LooseObject> {
		let i = *self.index.get(&o)?;
		Some(&mut self.list[i])
	}

	/// Pushes a car and the objects it touches apart, sharing out the speed they met at. The
	/// hardest knock's speed (m/s, 0 if none) and object (its index in list).
	pub fn hit(&mut self, car: &mut Car, track: &Track) -> (f32, Option<usize>) {
		let mut which = None;
		let mut hardest = 0.0f32;
		let fx = car.yaw.sin();
		let fz = car.yaw.cos();
		let fa = car.spec.wheel_front[2].abs();
		let ra = car.spec.wheel_rear[2].abs();
		let circles: [[f32; 2]; 2] =
			[[car.pos[0] + fx * fa, car.pos[2] + fz * fa], [car.pos[0] - fx * ra, car.pos[2] - fz * ra]];
		let cr = max(car.spec.wheel_front[0], car.spec.wheel_rear[0]) + 3.5;
		for (li, l) in self.list.iter_mut().enumerate() {
			if l.hangs.is_some() {
				let v = hit_hanging(l, car, &circles, cr, &track.objects[l.obj].rot);
				if v > hardest {
					hardest = v;
					which = Some(li);
				}
				continue;
			}
			// Lying down, it is driven over; the unmovable are the world's (add_unmovable).
			if l.unmovable || l.tilt > 60.0 || l.pos[1] + l.height < car.pos[1] || l.pos[1] > car.pos[1] + 15.0 {
				continue;
			}
			let dx0 = l.pos[0] - car.pos[0];
			let dz0 = l.pos[2] - car.pos[2];
			let reach = l.radius + cr + fa + ra;
			if dx0 * dx0 + dz0 * dz0 > reach * reach {
				continue;
			}
			for c in &circles {
				let dx = l.pos[0] - c[0];
				let dz = l.pos[2] - c[1];
				let d2 = dx * dx + dz * dz;
				let r = l.radius + cr;
				if d2 >= r * r || d2 < 1e-6 {
					continue;
				}
				let d = d2.sqrt();
				let nx = dx / d;
				let nz = dz / d;
				// The light ones are pushed away; the car is pushed off the heavy ones
				// (and off the hinged ones entirely).
				let share = if l.hinged { 0.0 } else { car.spec.mass / (car.spec.mass + l.mass) };
				l.pos[0] += nx * (r - d) * share;
				l.pos[2] += nz * (r - d) * share;
				car.pos[0] -= nx * (r - d) * (1.0 - share);
				car.pos[2] -= nz * (r - d) * (1.0 - share);
				let rel = (l.vel[0] - car.vel[0]) * nx + (l.vel[2] - car.vel[2]) * nz;
				if rel >= 0.0 {
					break;
				}
				// A lamp post gives way as it bends over: a lighter body against the car.
				let m = if l.hinged { 300.0 } else { l.mass };
				let j = -(1.0 + l.elasticity) * rel / (1.0 / car.spec.mass + 1.0 / m);
				car.vel[0] -= j / car.spec.mass * nx;
				car.vel[2] -= j / car.spec.mass * nz;
				let dv = j / m;
				if !l.hinged {
					l.vel[0] += dv * nx;
					l.vel[2] += dv * nz;
					l.vel[1] += min(dv * 0.3, 8.0);
					// Struck off its middle, it turns.
					let side = if (car.vel[0] * nz - car.vel[2] * nx) >= 0.0 { 1.0 } else { -1.0 };
					l.spin += side * min(dv * 40.0, 720.0);
				}
				// Taller than wide and knocked hard enough, it topples away from the knock.
				if if l.hinged { -rel > 4.0 } else { !l.upright && l.height > l.radius * 1.2 && dv > 1.0 } {
					// Already falling, it goes on the way it was.
					if l.tilt == 0.0 {
						l.tilt_axis = [nz, -nx];
					}
					l.tilt_rate = max(l.tilt_rate, min(dv * 30.0, 400.0) + (if l.hinged { 40.0 } else { 0.0 }));
				}
				l.moving = true;
				if -rel > hardest {
					hardest = -rel;
					which = Some(li);
				}
				break;
			}
		}
		(hardest, which)
	}

	pub fn update(&mut self, dt: f32, world: &CollisionWorld, track: &Track) {
		let g = 9.81f32;
		for l in self.list.iter_mut() {
			if !l.moving {
				continue;
			}
			if let Some(s) = &mut l.hangs {
				s.update(dt, -l.min[1] / 10.0);
				let out = s.out[0].hypot(s.out[1]);
				l.tilt = out.to_degrees();
				if out > 1e-6 {
					l.tilt_axis = [-s.out[1] / out, s.out[0] / out];
				}
				l.spin *= max(0.0, 1.0 - 0.6 * dt);
				l.yaw += l.spin * dt;
				if s.still() && l.spin.abs() < 1.0 {
					(s.out, s.rate) = ([0.0; 2], [0.0; 2]);
					(l.tilt, l.spin) = (0.0, 0.0);
					l.moving = false;
					l.burst = false;
				}
				continue;
			}
			if l.tilt_rate > 0.0 {
				// Falling over gathers speed until it lies.
				l.tilt_rate += 300.0 * dt;
				l.tilt += l.tilt_rate * dt;
				if l.tilt >= 90.0 {
					l.tilt = 90.0;
					l.tilt_rate = 0.0;
					l.fell = true;
				}
			}
			if !l.hinged {
				// 0x4545a0 and 0x453600 take 5 and 10% a frame off the speed of a light obstacle
				// (21) and a parked car (10), but only off the object's copy of it, which the
				// physics writes anew every frame (0x4aa2bf) and never reads.
				l.vel[1] -= g * dt;
				for k in 0..3 {
					l.pos[k] += l.vel[k] * 10.0 * dt;
				}
				l.chunk = world.nearest_chunk(l.pos[0], l.pos[2], l.chunk);
				// Contact is the lowest rotated corner reaching the ground, and the
				// velocity into the ground (along its normal) is taken out or bounced.
				let (lo_y, hi_y) = rotated_y_bounds(l, track.objects[l.obj].rot);
				let mut on_ground = false;
				if let Some(gh) = world.ground(l.pos[0], l.pos[2], l.pos[1] - lo_y + 20.0, l.chunk)
					&& l.pos[1] + lo_y <= gh.y
				{
					l.pos[1] = gh.y - lo_y;
					let n = gh.normal;
					let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
					let vn = (l.vel[0] * n[0] + l.vel[1] * n[1] + l.vel[2] * n[2]) / nl;
					if vn < 0.0 {
						let k = if vn < -2.0 { 1.0 + l.elasticity } else { 1.0 };
						l.vel[0] -= k * vn * n[0] / nl;
						l.vel[1] -= k * vn * n[1] / nl;
						l.vel[2] -= k * vn * n[2] / nl;
					}
					on_ground = true;
				}
				let (mut px, mut pz) = (l.pos[0], l.pos[2]);
				let pushed = world.push_out(
					&mut px,
					&mut pz,
					l.radius,
					l.pos[1] + lo_y + 1.0,
					l.pos[1] + hi_y.max(lo_y + 1.0),
					l.chunk,
				);
				l.pos[0] = px;
				l.pos[2] = pz;
				if let Some(n) = pushed {
					let nl = (n[0] * n[0] + n[1] * n[1]).sqrt();
					if nl > 0.0 {
						let vn = (l.vel[0] * n[0] + l.vel[2] * n[1]) / nl;
						if vn < 0.0 {
							l.vel[0] -= (1.0 + l.elasticity) * vn * n[0] / nl;
							l.vel[2] -= (1.0 + l.elasticity) * vn * n[1] / nl;
						}
					}
				}
				if on_ground && l.upright {
					// No friction at all: only Ipion's damping, 0.05 and 0.6 (0x4a9130).
					l.vel[0] *= 1.0 - 0.05 * dt;
					l.vel[2] *= 1.0 - 0.05 * dt;
					l.spin *= max(0.0, 1.0 - 0.6 * dt);
				} else if on_ground {
					let sp = (l.vel[0] * l.vel[0] + l.vel[2] * l.vel[2]).sqrt();
					let stop = max(l.friction, 0.3) * g * dt;
					let k = if sp > stop { (sp - stop) / sp } else { 0.0 };
					l.vel[0] *= k;
					l.vel[2] *= k;
					l.spin *= max(0.0, 1.0 - 3.0 * dt);
				}
				l.yaw += l.spin * dt;
				if on_ground
					&& l.vel[1].abs() < 0.05
					&& l.vel[0].abs() + l.vel[2].abs() < 0.05
					&& l.spin.abs() < 5.0
					&& l.tilt_rate == 0.0
				{
					l.moving = false;
					l.vel = [0.0; 3];
					l.spin = 0.0;
					l.burst = false;
				}
			} else if l.tilt_rate == 0.0 {
				l.moving = false;
				l.burst = false;
			}
		}
		self.knock_each_other(track);
	}

	/// Ipion's bodies knock into each other too: one sliding into another pushes it away (the
	/// lighter more), sharing out the speed they met at; a lamp post hit hard enough falls.
	fn knock_each_other(&mut self, track: &Track) {
		for i in 0..self.list.len() {
			{
				let a = &self.list[i];
				if !a.moving || a.hinged || a.hangs.is_some() || a.tilt > 60.0 {
					continue;
				}
			}
			for k in 0..self.list.len() {
				if k == i {
					continue;
				}
				let (a, b) = pair_mut(&mut self.list, i, k);
				if b.unmovable
					|| b.hangs.is_some()
					|| b.tilt > 60.0
					|| a.pos[1] > b.pos[1] + b.height
					|| b.pos[1] > a.pos[1] + a.height
				{
					continue;
				}
				let dx = b.pos[0] - a.pos[0];
				let dz = b.pos[2] - a.pos[2];
				let r = a.radius + b.radius;
				let d2 = dx * dx + dz * dz;
				if d2 >= r * r || d2 < 1e-6 {
					continue;
				}
				// Placed overlapping (a row of pilons), they stay as they were put.
				let (ao, bo) = (&track.objects[a.obj], &track.objects[b.obj]);
				let ox = bo.pos[0] - ao.pos[0];
				let oz = bo.pos[2] - ao.pos[2];
				if ox * ox + oz * oz < r * r {
					continue;
				}
				let d = d2.sqrt();
				let nx = dx / d;
				let nz = dz / d;
				let share = if b.hinged { 0.0 } else { a.mass / (a.mass + b.mass) };
				b.pos[0] += nx * (r - d) * share;
				b.pos[2] += nz * (r - d) * share;
				a.pos[0] -= nx * (r - d) * (1.0 - share);
				a.pos[2] -= nz * (r - d) * (1.0 - share);
				let rel = (b.vel[0] - a.vel[0]) * nx + (b.vel[2] - a.vel[2]) * nz;
				if rel >= 0.0 {
					continue;
				}
				let mb = if b.hinged { 300.0 } else { b.mass };
				let e = min(a.elasticity, b.elasticity);
				let j = -(1.0 + e) * rel / (1.0 / a.mass + 1.0 / mb);
				a.vel[0] -= j / a.mass * nx;
				a.vel[2] -= j / a.mass * nz;
				let dv = j / mb;
				if !b.hinged {
					b.vel[0] += dv * nx;
					b.vel[2] += dv * nz;
					let side = if (a.vel[0] * nz - a.vel[2] * nx) >= 0.0 { 1.0 } else { -1.0 };
					b.spin += side * min(dv * 40.0, 720.0);
				}
				if if b.hinged { -rel > 4.0 } else { !b.upright && b.height > b.radius * 1.2 && dv > 1.0 } {
					if b.tilt == 0.0 {
						b.tilt_axis = [nz, -nx];
					}
					b.tilt_rate = max(b.tilt_rate, min(dv * 30.0, 400.0) + (if b.hinged { 40.0 } else { 0.0 }));
				}
				if !b.unmovable {
					b.moving = true;
				}
			}
		}
	}

	/// The ones within `range` chunks of chunk (of n).
	pub fn draw(&self, r: &Renderer, chunk: i32, n: i32, range: i32, track: &Track) {
		for l in &self.list {
			let d = ((l.chunk - chunk) % n + n) % n;
			if d > range && d < n - range {
				continue;
			}
			if l.parts.is_empty() {
				continue;
			}
			let o = &track.objects[l.obj];
			glPushMatrix();
			glTranslatef(l.pos[0], l.pos[1], l.pos[2]);
			if l.tilt > 0.0 {
				gl_rotate(l.tilt, l.tilt_axis[0], 0.0, l.tilt_axis[1]);
			}
			gl_rotate(o.rot[1] + l.yaw, 0.0, 1.0, 0.0);
			gl_rotate(o.rot[0], 1.0, 0.0, 0.0);
			gl_rotate(o.rot[2], 0.0, 0.0, 1.0);
			for (mesh, tex) in &l.parts {
				r.draw_mesh(mesh, *tex, None);
			}
			glPopMatrix();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engine::mesh::MeshVertex;
	use crate::engine::road::Road;
	use crate::game::car::{CarInput, CarSpec};
	use crate::game::track::TrackObject;
	use crate::res::archive::NamedArchive;
	use std::fmt::Write;

	fn alone(l: LooseObject) -> (LooseObjects, Track) {
		let track = Track { objects: vec![TrackObject::default()], ..Default::default() };
		(LooseObjects { list: vec![l], ..Default::default() }, track)
	}

	/// The container on its cable: it swings out as a car runs into it, and back to rest.
	#[test]
	fn what_hangs_swings() {
		let swing = Swing { min: [-50.0, -20.0], max: [50.0, 20.0], ..Default::default() };
		let (mut loose, track) = alone(LooseObject {
			mass: 400.0,
			elasticity: 0.0,
			pos: [0.0, 190.0, 0.0],
			min: [-50.0, -189.6, -20.0],
			max: [50.0, 0.0, 20.0],
			hangs: Some(swing),
			..Default::default()
		});
		let world = CollisionWorld::default();
		let mut car = Car { pos: [30.0, 0.0, -100.0], vel: [0.0, 0.0, 20.0], ..Default::default() };
		assert_eq!(loose.hit(&mut car, &track).0, 0.0);
		car.pos[2] = -40.0;
		let (v, which) = loose.hit(&mut car, &track);
		assert!(v > 19.0 && which == Some(0), "{v}");
		assert!(car.vel[2] > 5.0 && car.vel[2] < 19.0, "{}", car.vel[2]);
		loose.update(0.01, &world, &track);
		assert!(loose.list[0].hangs.unwrap().out[1] > 0.0 && loose.list[0].tilt > 0.0);
		let mut most = 0.0f32;
		for _ in 0..6000 {
			loose.update(0.01, &world, &track);
			most = most.max(loose.list[0].tilt);
		}
		assert!(most > 5.0 && most < 90.0, "{most}");
		assert!(!loose.list[0].moving && loose.list[0].tilt == 0.0);
		assert_eq!(loose.list[0].pos, [0.0, 190.0, 0.0]);
	}

	/// A lamp post knocked over lies across the road, and the wheels go over it.
	#[test]
	fn a_fallen_post_is_a_bump() {
		let (mut loose, track) =
			alone(LooseObject { mass: 2000.0, radius: 1.2, height: 73.0, hinged: true, ..Default::default() });
		let mut world = CollisionWorld::default();
		let mut road = Road::default();
		road.chunks.push(Default::default());
		world.build(&road);
		let v = |x: f32, z: f32| MeshVertex { x, z, ..Default::default() };
		let ground = Mesh {
			vertices: vec![v(-500.0, -500.0), v(500.0, -500.0), v(500.0, 500.0), v(-500.0, 500.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&ground, &[0.0; 3], &[0.0; 3], 0);
		let mut car = Car { pos: [0.0, 0.0, -25.0], vel: [0.0, 0.0, 20.0], ..Default::default() };
		assert!(loose.hit(&mut car, &track).0 > 0.0);
		assert!(loose.poles().is_empty());
		for _ in 0..300 {
			loose.update(0.01, &world, &track);
		}
		world.poles = loose.poles();
		assert_eq!(world.poles.len(), 1);
		let y = |x: f32, z: f32, top: f32| world.ground(x, z, top, 0).map(|g| g.y);
		assert!((y(0.0, 40.0, 5.0).unwrap() - 2.0).abs() < 0.01, "{:?}", world.poles);
		assert_eq!(y(3.0, 40.0, 5.0), Some(0.0));
		assert_eq!(y(0.0, 80.0, 5.0), Some(0.0));
		// Not from under it.
		assert_eq!(y(0.0, 40.0, 1.0), Some(0.0));
	}

	/// The skip container turns about the vertical only, however tall it is.
	#[test]
	fn an_upright_one_never_topples() {
		for upright in [true, false] {
			let (mut loose, track) =
				alone(LooseObject { mass: 50.0, radius: 11.8, height: 20.4, upright, ..Default::default() });
			let mut car = Car { pos: [0.0, 0.0, -30.0], vel: [0.0, 0.0, 15.0], ..Default::default() };
			assert!(loose.hit(&mut car, &track).0 > 0.0);
			assert_eq!(loose.list[0].tilt_rate == 0.0, upright);
		}
	}

	fn b(f: f32) -> String {
		format!("{:08x}", f.to_bits())
	}

	fn input(i: i32) -> CarInput {
		CarInput {
			steer: ((i / 45) % 5 - 2) as f32 * 0.45,
			throttle: if (i % 240) < 180 { 1.0 } else { 0.25 },
			brake: if (i % 240) >= 200 { 1.0 } else { 0.0 },
			hold: i < 30,
			turbo: (i / 120) % 6 == 3,
			handbrake: (i % 400) >= 350 && (i % 400) < 370,
		}
	}

	/// A car driven through stage 0 (and, with loose_mode, through objects put on the road),
	/// printed bit for bit: the same as the C++ port's car.cpp and loose_objects.cpp printed (built with -ffp-contract=off).
	fn trace(loose_mode: bool) -> String {
		let mut out = String::new();
		let mut rcs = NamedArchive::default();
		assert!(rcs.open(&crate::res::archive::test_data(), "rcs"));
		let rcs = Rc::new(rcs);
		let mut track = Track::default();
		assert_eq!(track.load(&crate::res::archive::test_data(), 0, 0), "");
		let mut world = CollisionWorld::default();
		world.build(&track.road);
		let mut meshes = MeshCache::new(rcs.clone());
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
		let mut car = Car::default();
		let err = car.spec.load(&crate::res::archive::test_data(), "league0", 0, 1, 1, 1, 1);
		let s = &car.spec;
		writeln!(
			out,
			"spec '{}' {} {} {} {} {} {} {} {} {} {} {} {}",
			err,
			s.name,
			s.animation,
			s.sound,
			s.damage_set,
			s.r#type,
			s.dynamics,
			b(s.mass),
			b(s.top_speed),
			b(s.brake_front),
			b(s.brake_rear),
			b(s.wheel_front[2]),
			s.gear_count
		)
		.unwrap();
		writeln!(
			out,
			"find {} {}",
			CarSpec::find(&crate::res::archive::test_data(), "league0", &car.spec.name),
			CarSpec::find(&crate::res::archive::test_data(), "traffic", "nope")
		)
		.unwrap();
		let n = track.road.chunks.len() as i32;
		const TYPES: [i32; 7] = [2, 3, 7, 18, 21, 22, 10];
		let base = track.objects.len();
		if loose_mode {
			let mut c = 2;
			while c < n {
				let p = track.road_centre(c);
				track.objects.push(TrackObject {
					pos: [p[0] + ((c % 3) - 1) as f32 * 12.0, p[1], p[2]],
					chunk: c,
					r#type: TYPES[((c / 2) % 7) as usize],
					..Default::default()
				});
				c += 2;
			}
		}
		let mut loose = LooseObjects::default();
		for k in base..track.objects.len() {
			let o = &track.objects[k];
			let mut l = LooseObject { obj: k, ..Default::default() };
			match o.r#type {
				2 => (l.mass, l.friction, l.elasticity) = (10.0, 1.0, 0.6),
				3 => (l.mass, l.friction) = (50.0, 0.9),
				7 => (l.mass, l.friction) = (150.0, 0.9),
				10 => (l.mass, l.friction) = (2000.0, 1.4),
				18 => (l.mass, l.friction, l.elasticity, l.hinged) = (2000.0, 0.9, 0.0, true),
				21 => (l.mass, l.friction) = (400.0, 0.9),
				22 => (l.mass, l.friction) = (10.0, 0.9),
				_ => {}
			}
			l.radius = 4.0 + (o.chunk % 4) as f32;
			l.height = ((o.chunk % 5) * 4 + 3) as f32;
			l.pos = o.pos;
			l.chunk = o.chunk;
			loose.list.push(l);
		}
		let dt = 1.0f32 / 60.0;
		for i in 0..3000 {
			if i % 600 == 0 {
				car.place(&world, &track, (i / 600) * 25, if (i / 600) % 2 != 0 { 15.0 } else { -15.0 });
			}
			car.step(&world, &input(i), dt);
			let c = &car;
			let fields = [
				b(c.pos[0]),
				b(c.pos[1]),
				b(c.pos[2]),
				b(c.yaw),
				b(c.vel[0]),
				b(c.vel[1]),
				b(c.vel[2]),
				b(c.yaw_rate),
				b(c.steer),
				b(c.up[0]),
				b(c.up[1]),
				b(c.up[2]),
				b(c.wheel_spin),
				c.gear.to_string(),
				b(c.rpm),
				c.chunk.to_string(),
				(c.on_grass as i32).to_string(),
				b(c.wall_hit),
				(c.airborne as i32).to_string(),
				(c.touching_wall as i32).to_string(),
			];
			writeln!(out, "{} {}", i, fields.join(" ")).unwrap();
			if i % 100 == 0 {
				let (r, u, f) = car.axes();
				let fields = [r[0], r[1], r[2], u[1], f[0], f[1], f[2], car.speed_kmh()].map(b);
				writeln!(out, "axes {}", fields.join(" ")).unwrap();
			}
			if loose_mode {
				let (v, w) = loose.hit(&mut car, &track);
				loose.update(dt, &world, &track);
				writeln!(out, "hit {} {}", b(v), w.map_or(-1, |w| w as i32)).unwrap();
				if i % 20 == 0 {
					for (k, l) in loose.list.iter().enumerate() {
						if l.moving || l.tilt > 0.0 || l.yaw != 0.0 {
							let fields = [
								b(l.pos[0]),
								b(l.pos[1]),
								b(l.pos[2]),
								b(l.vel[0]),
								b(l.vel[1]),
								b(l.vel[2]),
								b(l.yaw),
								b(l.spin),
								b(l.tilt),
								b(l.tilt_rate),
								(l.moving as i32).to_string(),
								(l.fell as i32).to_string(),
								(l.burst as i32).to_string(),
								l.chunk.to_string(),
							];
							writeln!(out, "  {} {}", k, fields.join(" ")).unwrap();
						}
					}
				}
			}
		}
		out
	}

	#[test]
	fn reads_the_scripted_physics() {
		if !std::path::Path::new(&crate::res::archive::test_data()).is_dir() {
			return;
		}
		let s = read_scripted(&crate::res::archive::test_data());
		assert!(!s.is_empty());
		for (k, v) in &s {
			assert_eq!(*k, lower(k));
			if std::env::var_os("A2_XCHECK_DIR").is_some() {
				println!("{} {} {} {} '{}' {}", k, v.mass, v.friction, v.elasticity, v.sound, v.sound_loops as i32);
			}
		}
	}

	/// The traces' FNV-1a hashes: what the port does now, to catch changes, not the
	/// original's traces. Set them anew after a wanted change to the car or the objects.
	/// A2_XCHECK_DIR: where to write the traces, to compare them line by line.
	#[test]
	fn drives_and_knocks_on_stage_0() {
		if !std::path::Path::new(&crate::res::archive::test_data()).is_dir() {
			return;
		}
		for (loose_mode, file, hash) in
			[(false, "car_rust.txt", 0xba8321b99cd6450au64), (true, "loose_rust.txt", 0xe70622d03982743b)]
		{
			let t = trace(loose_mode);
			if let Ok(dir) = std::env::var("A2_XCHECK_DIR") {
				std::fs::write(std::path::Path::new(&dir).join(file), &t).unwrap();
			}
			let h = t.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
			assert_eq!(h, hash, "{file}");
		}
	}
}
