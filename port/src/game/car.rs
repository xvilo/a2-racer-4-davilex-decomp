//! A car: what it is (CAR_CFG.INI, VDYNS.DAT, its animation) and how it drives.
//!
//!   CAR_CFG.INI [league<n>] / [traffic] n=  name, animation, driver, engine sound, a number
//!                     (600, 1500...), car type, a number (5000), dynamics type, damage set
//!               [wheel_positions] <car type>=  front x, y, z, rear x, y, z
//!               [light_positions] <car type>=  front x, y, z, rear x, y, z
//!   VDYNS.DAT         100 records of 616 bytes (Car_dynm.cpp), one per dynamics type; the
//!                     values used here, by offset (FUN_00429710; the names are the tweak
//!                     menus', FUN_00434c20 and FUN_00434900): 0x00 mass, 0x18 extra gravity,
//!                     0x1c and 0x30 brakes, 0x48 gear count, 0x5c horsepower, 0x70 and 0x84
//!                     maximum and minimum rpm, 0x98 top speed in km/h, 0xac the front axle's
//!                     share of the torque, 0xc0 axle ratio, 0xd4 gear ratios, 0x14c.. tyres,
//!                     0x264 wheel radius; and for the suspension 4, 8 and 0xc the mass
//!                     centre from the hull's (dm), 0x1ec and 0x228 the front and rear springs
//!                     (N/m), 0x200 and 0x23c their damping (N s/m), 0x214 and 0x250 the
//!                     stabilisers (N/m).
//!   The animation's frames: 0 body, 1 wheel, 2 windows, 3 and 4 lights.
//!
//! The original simulates the car with the Ipion physics library. The port drives it with
//! its own model: a car on four sampled ground points, with a spinning pair of wheels on each
//! axle that grip the ground by Coulomb friction, given the torques, friction, gravity and
//! damping the original gives Ipion.
//!
//! A car with a hull also rides on the original's four springs: its body has height, pitch
//! and roll of its own over the wheels (see Suspension).

use crate::engine::collision::CollisionWorld;
use crate::game::track::Track;
use crate::res::archive::{equal_ci, find_file_ci, rdf32, read_file_ci};
use crate::xvga::inifile::{IniFile, atof, atoi, split_fields};
use std::f32::consts::PI;

#[derive(Clone, Debug)]
pub struct CarSpec {
	pub name: String,
	pub animation: String,
	pub driver: String,
	pub sound: String,
	/// the car's sound set: car_snd.ini [Car<n>], sound.ini RACER_<n>
	/// kg (CAR_CFG.INI): what the car hits others and the walls with, and its turbo is
	/// measured by (the original's object +0xb0); racers move by VDYNS.DAT's `mass`.
	pub knock_mass: f32,
	/// damage_set: damage.ini [Damage Models]
	pub damage_set: String,
	pub r#type: i32,
	pub dynamics: i32,
	pub wheel_front: [f32; 3],
	pub wheel_rear: [f32; 3],
	/// The left ones.
	pub light_front: [f32; 3],
	pub light_rear: [f32; 3],
	pub mass: f32,
	/// km/h
	pub top_speed: f32,
	/// Tyre Magic-Formula coefficients front/rear (A, B, C, D from VDYNS.DAT).
	pub tyre_f: [f32; 4],
	pub tyre_r: [f32; 4],
	/// Brake powers front/rear by ABS level (VDYNS 0x1c/0x30).
	pub brake_front: f32,
	pub brake_rear: f32,
	/// Added to the car's own weight, as a multiple of it (VDYNS 0x18).
	pub extra_gravity: f32,
	/// The front axle's share of the engine's torque (VDYNS 0xac).
	pub front_share: f32,
	/// Engine HP and rev limits by motor level (VDYNS 0x5c/0x70/0x84), axle ratio (0xc0).
	pub hp: f32,
	pub max_rpm: f32,
	pub min_rpm: f32,
	pub axle_ratio: f32,
	/// Wheel radius in dm (VDYNS 0x264: 4, or 6 for the heavy types).
	pub wheel_radius: f32,
	pub gears: [f32; 6],
	pub gear_count: i32,
	/// The mass centre's offset from the hull's, dm (VDYNS 4, 8, 0xc; 4a14f0).
	pub mass_centre: [f32; 3],
	/// The height in the model at which its front, rear, left and right meet others, dm: the
	/// middle of the points farthest out that way.
	pub bumpers: Option<[f32; 4]>,
	/// The body model's outermost points, dm: what it lies on when it tips over.
	pub corners: Vec<[f32; 3]>,
	/// Front and rear springs, their damping while extending, and stabilisers (VDYNS
	/// 0x1ec/0x228, 0x200/0x23c, 0x214/0x250; FUN_00429710 to FUN_004a2590).
	pub spring: [f32; 2],
	pub damping: [f32; 2],
	pub stabiliser: [f32; 2],
	/// The body model's bounds, dm. None: no suspension (the original's traffic is a plain
	/// body without wheels, FUN_0042a3d0).
	pub hull: Option<([f32; 3], [f32; 3])>,
}

/// The engine, brakes and gears are the original's own defaults (FUN_004a22a0).
impl Default for CarSpec {
	fn default() -> Self {
		CarSpec {
			name: String::new(),
			animation: String::new(),
			driver: String::new(),
			sound: String::new(),
			knock_mass: 600.0,
			damage_set: String::new(),
			r#type: 0,
			dynamics: 0,
			wheel_front: [7.5, 0.0, 13.0],
			wheel_rear: [7.5, 0.0, -15.0],
			light_front: [6.0, 8.0, 20.0],
			light_rear: [6.0, 8.0, -20.0],
			mass: 600.0,
			top_speed: 180.0,
			tyre_f: [45.0, 0.0, 0.0, 1.0],
			tyre_r: [45.0, 0.0, 0.0, 6.0],
			brake_front: 0.5,
			brake_rear: 1.5,
			extra_gravity: 1.5,
			front_share: 0.75,
			hp: 120.0,
			max_rpm: 4000.0,
			min_rpm: 1500.0,
			axle_ratio: 3.8,
			wheel_radius: 4.0,
			gears: [2.8, 2.2, 1.3, 1.0, 0.8, 0.0],
			gear_count: 5,
			// FUN_004a22a0, but for the stabilisers and the mass centre, which it leaves.
			mass_centre: [0.0; 3],
			bumpers: None,
			corners: Vec::new(),
			spring: [15000.0; 2],
			damping: [8000.0; 2],
			stabiliser: [0.0; 2],
			hull: None,
		}
	}
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CarInput {
	/// -1 left .. 1 right
	pub steer: f32,
	/// 0..1
	pub throttle: f32,
	/// 0..1
	pub brake: f32,
	/// Held on the line (before the start).
	pub hold: bool,
	/// The turbo burning.
	pub turbo: bool,
	/// The rear wheels locked.
	pub handbrake: bool,
}

/// The sprung body over the wheels. The original hangs each Ipion wheel from the body on a
/// spring actuator along the body's upright axis (4fc4f0; 50d990: force = stretch x spring -
/// damping x speed, the damping a fifth as large while closing, at most 80000 N) with an
/// anti-roll actuator on each axle (4fc030). This is an approximation of that with the same
/// constants: the wheels carry no mass up and down but follow the ground (the port's four
/// sampled points), the hull is its model's box, and Ipion's solver and the wheels' own play
/// are not reproduced. The pre-tension the
/// original computes (4a2aca) is under a millimetre and left out. The limits on the
/// damper's speed, the angles and the height are the port's own guards, the ground under
/// the wheels jumping where Ipion's wheels would roll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Suspension {
	/// The mass centre's height over where the springs are unloaded, m.
	pub heave: f32,
	/// How the body is turned over its wheels: a unit quaternion (x, y, z, w) about the
	/// car's right, up and forward. Its heading is the car's yaw.
	turn: [f32; 4],
	/// The body's own upward speed, m/s, and its turning, rad/s: the nose up, and the right
	/// side down.
	pub heave_speed: f32,
	pub pitch_rate: f32,
	pub roll_rate: f32,
}

impl Default for Suspension {
	fn default() -> Self {
		Suspension { heave: 0.0, turn: [0.0, 0.0, 0.0, 1.0], heave_speed: 0.0, pitch_rate: 0.0, roll_rate: 0.0 }
	}
}

/// One turn after another: q, then p.
fn turn_after(p: [f32; 4], q: [f32; 4]) -> [f32; 4] {
	let ([a, b, c, d], [x, y, z, w]) = (p, q);
	unit([
		d * x + a * w + b * z - c * y,
		d * y + b * w + c * x - a * z,
		d * z + c * w + a * y - b * x,
		d * w - a * x - b * y - c * z,
	])
}

fn unit(q: [f32; 4]) -> [f32; 4] {
	let l = q.iter().map(|v| v * v).sum::<f32>().sqrt();
	if l > 1e-6 { q.map(|v| v / l) } else { [0.0, 0.0, 0.0, 1.0] }
}

impl Suspension {
	/// A body standing still, `heave` m up, its nose up by `pitch` and its right side down
	/// by `roll`, radians.
	pub fn tipped(heave: f32, pitch: f32, roll: f32) -> Suspension {
		let ((sp, cp), (sr, cr)) = ((pitch / 2.0).sin_cos(), (roll / 2.0).sin_cos());
		let turn = turn_after([-sp, 0.0, 0.0, cp], [0.0, 0.0, -sr, cr]);
		Suspension { heave, turn, ..Default::default() }
	}

	/// A direction of the body (right, up, forward), turned with it.
	fn turned(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
		let [a, b, c, w] = self.turn;
		let t = [2.0 * (b * z - c * y), 2.0 * (c * x - a * z), 2.0 * (a * y - b * x)];
		[x + w * t[0] + b * t[2] - c * t[1], y + w * t[1] + c * t[0] - a * t[2], z + w * t[2] + a * t[1] - b * t[0]]
	}

	/// Radians: the nose up, and the right side down.
	pub fn pitch(&self) -> f32 {
		clamp(self.turned([0.0, 0.0, 1.0])[1], -1.0, 1.0).asin()
	}

	pub fn roll(&self) -> f32 {
		(-self.turned([1.0, 0.0, 0.0])[1]).atan2(self.turned([0.0, 1.0, 0.0])[1])
	}

	/// How far up its own up points over its wheels: 1 level, -1 on its roof.
	fn upright(&self) -> f32 {
		self.turned([0.0, 1.0, 0.0])[1]
	}

	/// Turns on for dt. Returns the change of heading that came of it, which it hands over
	/// to the car; none while it is on its side or its roof, where it has no clear heading.
	fn turn_on(&mut self, dt: f32) -> f32 {
		let (x, z) = (-self.pitch_rate * dt / 2.0, -self.roll_rate * dt / 2.0);
		self.turn = turn_after([x, 0.0, z, 1.0], self.turn);
		if self.upright() < 0.2 {
			return 0.0;
		}
		let about_up = unit([0.0, self.turn[1], 0.0, self.turn[3]]);
		self.turn = turn_after([0.0, -about_up[1], 0.0, about_up[3]], self.turn);
		let yaw = turn_between(0.0, 2.0 * about_up[1].atan2(about_up[3]));
		// The rates are about the car's axes, which have turned.
		let (sin, cos) = yaw.sin_cos();
		let (x, z) = (-self.pitch_rate, -self.roll_rate);
		(self.pitch_rate, self.roll_rate) = (z * sin - x * cos, -(x * sin + z * cos));
		yaw
	}

	/// Between two steps, for drawing.
	pub fn lerp(&self, to: &Suspension, a: f32) -> Suspension {
		// The short way round.
		let same = (0..4).map(|k| self.turn[k] * to.turn[k]).sum::<f32>() >= 0.0;
		let end = to.turn.map(|v| if same { v } else { -v });
		Suspension {
			heave: self.heave + (to.heave - self.heave) * a,
			turn: unit([0, 1, 2, 3].map(|k| self.turn[k] + (end[k] - self.turn[k]) * a)),
			..*to
		}
	}
}

/// From one angle to another the short way, -PI..PI.
fn turn_between(from: f32, to: f32) -> f32 {
	(to - from + PI).rem_euclid(2.0 * PI) - PI
}

/// Where the hull and the wheels are about the mass centre.
struct Chassis {
	/// The mass centre in the model, dm.
	centre: [f32; 3],
	/// The height in the model that is on the road with the springs unloaded, dm.
	ground: f32,
	/// Each wheel (front left, front right, rear left, rear right): right and forward of
	/// the mass centre, m.
	at: [[f32; 2]; 4],
	/// The wheel centres over the mass centre, where the tyres' push along the car reaches
	/// the body (a wheel turns freely about its axle), m.
	lever: f32,
	/// The tyres' feet over the mass centre, where their push across reaches it (a wheel
	/// can't tilt against the body), m.
	side_lever: f32,
	/// How far a wheel can close before the hull is on the ground, m.
	travel: f32,
	/// About the sideways and the forward axis, kg m2.
	inertia: [f32; 2],
}

/// Ipion's inertia about the sideways and forward axes is multiplied by these (the body's
/// template, FUN_00429710: 1.0, 1.7 upright, 1.8).
const PITCH_INERTIA_FACTOR: f32 = 1.0;
const ROLL_INERTIA_FACTOR: f32 = 1.8;
/// The springs' largest force, N (0x479c4000 in FUN_00429710).
const SPRING_MAX: f32 = 80000.0;

#[derive(Clone, Debug)]
pub struct Car {
	pub spec: CarSpec,
	/// The car's origin (on the ground under its middle), game units. Game units are
	/// decimetres; the model works in metres and seconds.
	pub pos: [f32; 3],
	/// Radians; 0 faces +z.
	pub yaw: f32,
	/// m/s, world
	pub vel: [f32; 3],
	/// rad/s
	pub yaw_rate: f32,
	/// Front wheel angle, radians.
	pub steer: f32,
	pub up: [f32; 3],
	/// Radians.
	pub wheel_spin: f32,
	pub gear: i32,
	pub rpm: f32,
	/// Where on the road it is.
	pub chunk: i32,
	pub on_grass: bool,
	/// The hardest knock into a wall since it was last cleared: the speed into it, m/s.
	pub wall_hit: f32,
	pub airborne: bool,
	/// Seconds since a wheel last touched the ground (FUN_00403170).
	pub airtime: f32,
	/// The front and rear wheels' angular speeds, rad/s.
	pub wheel_speed: [f32; 2],
	pub touching_wall: bool,
	/// How high each wheel stood after the last step, over pos (dm); see `wheel_top`.
	pub wheel_rise: [f32; 4],
	/// None until the first step (then at rest), or without a hull.
	pub suspension: Option<Suspension>,
	/// The body's answer to the brakes' torque, Nm, the nose up positive (4fc2d0). Only
	/// braking sets it (4a3167), so the last stays on.
	pub counter_torque: f32,
	/// A traffic car: no wheels to grip with, a single body on the road (see slide).
	pub sliding: bool,
	/// Such a body's half width and half length, game units.
	pub hull: [f32; 2],
}

impl Default for Car {
	fn default() -> Self {
		Car {
			spec: CarSpec::default(),
			pos: [0.0; 3],
			yaw: 0.0,
			vel: [0.0; 3],
			yaw_rate: 0.0,
			steer: 0.0,
			up: [0.0, 1.0, 0.0],
			wheel_spin: 0.0,
			gear: 1,
			rpm: 0.0,
			chunk: -1,
			on_grass: false,
			wall_hit: 0.0,
			airborne: false,
			airtime: 0.0,
			wheel_speed: [0.0; 2],
			touching_wall: false,
			wheel_rise: [0.0; 4],
			suspension: None,
			counter_torque: 0.0,
			sliding: false,
			hull: [0.0; 2],
		}
	}
}

/// Game units per metre.
pub const UNITS: f32 = 10.0;
const GRAVITY: f32 = 9.81;
/// Each wheel's mass (FUN_004294f0) and, as a solid ball, its inertia over its radius squared.
const WHEEL_MASS: f32 = 150.0;
const WHEEL_INERTIA: f32 = 0.4 * WHEEL_MASS;
/// How much of the wheels' torque the body gets back (0x4a23b7).
const COUNTER_TORQUE: f32 = 0.1;
/// The bodies' damping per second (FUN_00429710, FUN_004294f0).
const SPEED_DAMP: f32 = 0.05;
const ROT_DAMP: f32 = 0.6;
/// Ipion's inertia about the car's upright axis is multiplied by this (FUN_00429710).
const YAW_INERTIA_FACTOR: f32 = 1.7;
/// A traffic car's "ObjectMaterial" (friction 0.9; FUN_0042a3d0, 42a57b) on the road's 1.0.
const HULL_FRICTION: f32 = 0.9;
/// A traffic car lies flat on the road while its up points at least this far up over it.
const LEVEL: f32 = 0.98;
/// The front wheels' angle at full steer: 100 * 0.006666667 rad (FUN_00428c70).
pub const MAX_STEER: f32 = 100.0 * 0.006666667;

/// Ipion multiplies the two materials' values in a knock (4fd120, 4fd150): the cars'
/// "ObjectMaterial" has friction 0.6 and elasticity 0.1 (429911), the road's "ChunkMaterial",
/// its rails with it, 1.0 and 0.1 (4ac1d5).
pub const RESTITUTION: f32 = 0.1 * 0.1;
pub const WALL_FRICTION: f32 = 0.6 * 1.0;
pub const CAR_FRICTION: f32 = 0.6 * 0.6;
/// A racer's against a traffic car's: friction 0.9, elasticity 0.2 (42a57b).
pub const TRAFFIC_FRICTION: f32 = 0.6 * 0.9;
pub const TRAFFIC_RESTITUTION: f32 = 0.1 * 0.2;

fn max(a: f32, b: f32) -> f32 {
	if a < b { b } else { a }
}

fn min(a: f32, b: f32) -> f32 {
	if b < a { b } else { a }
}

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
	if v < lo {
		lo
	} else if hi < v {
		hi
	} else {
		v
	}
}

fn vdyns(d: &[u8], record: i32, offset: i32) -> f32 {
	let p = (record as usize).wrapping_mul(616).wrapping_add(offset as usize);
	if p.wrapping_add(4) > d.len() {
		return 0.0;
	}
	rdf32(&d[p..])
}

impl CarSpec {
	/// Reads entry `index` of section (e.g. "league0") from CAR_CFG.INI and its dynamics
	/// record; motor/gearbox/tyres/abs are the upgrade levels (0 or 1). An error message, or empty.
	#[allow(clippy::too_many_arguments)]
	pub fn load(
		&mut self,
		dir: &str,
		section: &str,
		index: i32,
		motor: i32,
		gearbox: i32,
		tyres: i32,
		abs: i32,
	) -> String {
		let mut cfg = IniFile::default();
		let path = find_file_ci(dir, "CAR_CFG.INI");
		if path.is_empty() || !cfg.load(&path) {
			return "cannot read CAR_CFG.INI".to_string();
		}
		let f = split_fields(&cfg.get(section, &index.to_string()), ',');
		if f.len() < 9 {
			return format!("CAR_CFG.INI [{}] has no car {}", section, index);
		}
		self.name = f[0].clone();
		self.animation = f[1].clone();
		self.driver = f[2].clone();
		self.sound = f[3].clone();
		self.knock_mass = max(atof(&f[4]) as f32, 1.0);
		self.r#type = atoi(&f[5]);
		self.dynamics = atoi(&f[7]);
		self.damage_set = f[8].clone();
		{
			let w = split_fields(&cfg.get("light_positions", &self.r#type.to_string()), ',');
			if w.len() >= 6 {
				for k in 0..3 {
					self.light_front[k] = atof(&w[k]) as f32;
					self.light_rear[k] = atof(&w[3 + k]) as f32;
				}
			}
		}
		for key in ["wheel_positions"] {
			let w = split_fields(&cfg.get(key, &self.r#type.to_string()), ',');
			if w.len() >= 6 {
				for k in 0..3 {
					self.wheel_front[k] = atof(&w[k]) as f32;
					self.wheel_rear[k] = atof(&w[3 + k]) as f32;
				}
			}
		}
		let Some(d) = read_file_ci(dir, "VDYNS.DAT") else {
			return "cannot read VDYNS.DAT".to_string();
		};
		if d.len() < 616usize.wrapping_mul(self.dynamics.wrapping_add(1) as usize) {
			return "cannot read VDYNS.DAT".to_string();
		}
		let motor = motor.clamp(0, 1);
		let gearbox = gearbox.clamp(0, 1);
		let tyres = tyres.clamp(0, 1);
		let brake = abs.clamp(0, 1);
		self.mass = vdyns(&d, self.dynamics, 0x00);
		self.top_speed = vdyns(&d, self.dynamics, 0x98 + 4 * motor);
		self.hp = vdyns(&d, self.dynamics, 0x5c + 4 * motor);
		self.max_rpm = vdyns(&d, self.dynamics, 0x70 + 4 * motor);
		self.min_rpm = vdyns(&d, self.dynamics, 0x84 + 4 * motor);
		self.axle_ratio = vdyns(&d, self.dynamics, 0xc0 + 4 * motor);
		self.brake_front = vdyns(&d, self.dynamics, 0x1c + 4 * brake);
		self.brake_rear = vdyns(&d, self.dynamics, 0x30 + 4 * brake);
		self.extra_gravity = vdyns(&d, self.dynamics, 0x18);
		self.front_share = vdyns(&d, self.dynamics, 0xac + 4 * motor);
		self.wheel_radius = vdyns(&d, self.dynamics, 0x264);
		for k in 0..3 {
			self.mass_centre[k] = vdyns(&d, self.dynamics, 4 + 4 * k as i32);
		}
		// The springs go by the tyres' level (DAT_006fbb44).
		for (k, o) in [0, 0x3c].into_iter().enumerate() {
			self.spring[k] = vdyns(&d, self.dynamics, 0x1ec + o + 4 * tyres);
			self.damping[k] = vdyns(&d, self.dynamics, 0x200 + o + 4 * tyres);
			self.stabiliser[k] = vdyns(&d, self.dynamics, 0x214 + o + 4 * tyres);
		}
		for k in 0..4 {
			self.tyre_f[k] = vdyns(&d, self.dynamics, 0x14c + 4 * tyres + 0x14 * k as i32);
			self.tyre_r[k] = vdyns(&d, self.dynamics, 0x19c + 4 * tyres + 0x14 * k as i32);
		}
		for g in 0..6 {
			self.gears[g] = vdyns(&d, self.dynamics, 0xd4 + gearbox * 0x18 + 4 * g as i32);
		}
		self.gear_count = (vdyns(&d, self.dynamics, 0x48 + 4 * gearbox).to_bits() as i32).clamp(0, 6);
		if self.mass <= 0.0 {
			self.mass = 600.0;
		}
		if self.top_speed <= 0.0 {
			self.top_speed = 180.0;
		}
		if self.hp <= 0.0 {
			self.hp = 120.0;
		}
		if self.max_rpm <= 0.0 {
			self.max_rpm = 4000.0;
		}
		if self.min_rpm <= 0.0 {
			self.min_rpm = 1500.0;
		}
		if self.axle_ratio <= 0.0 {
			self.axle_ratio = 3.8;
		}
		if self.wheel_radius <= 0.0 {
			self.wheel_radius = 4.0;
		}
		if self.brake_front <= 0.0 {
			self.brake_front = 0.5;
		}
		if self.brake_rear <= 0.0 {
			self.brake_rear = 1.5;
		}
		if self.gear_count == 0 {
			self.gears[0] = 1.0;
			self.gear_count = 1;
		}
		String::new()
	}

	/// The entry of section whose name (the first field) is name; -1 if none.
	pub fn find(dir: &str, section: &str, name: &str) -> i32 {
		let mut cfg = IniFile::default();
		let path = find_file_ci(dir, "CAR_CFG.INI");
		if path.is_empty() || !cfg.load(&path) {
			return -1;
		}
		let count = cfg.get_int(section, "Count", 0);
		for i in 0..count {
			let f = split_fields(&cfg.get(section, &i.to_string()), ',');
			if !f.is_empty() && equal_ci(&f[0], name) {
				return i;
			}
		}
		-1
	}
}

impl Car {
	/// Puts the car on the road at chunk, facing the next chunk.
	pub fn place(&mut self, world: &CollisionWorld, track: &Track, c: i32, side: f32) {
		let n = track.road.chunks.len() as i32;
		let c = ((c % n) + n) % n;
		let a = track.road_centre(c);
		let b = track.road_centre(c + 1);
		self.yaw = (b[0] - a[0]).atan2(b[2] - a[2]);
		// Right of the direction of travel: (cos yaw, 0, -sin yaw).
		self.pos[0] = a[0] + self.yaw.cos() * side;
		self.pos[2] = a[2] - self.yaw.sin() * side;
		self.chunk = world.chunk_at(self.pos[0], self.pos[2], -1);
		self.pos[1] = match world.ground(self.pos[0], self.pos[2], a[1] + 50.0, self.chunk) {
			Some(hit) => hit.y,
			None => a[1],
		};
		self.vel = [0.0; 3];
		self.yaw_rate = 0.0;
		self.steer = 0.0;
		self.airtime = 0.0;
		self.wheel_speed = [0.0; 2];
		self.gear = 1;
		self.suspension = None;
	}

	/// Puts the car at a position (game units) facing yaw, standing still.
	pub fn place_at(&mut self, world: &CollisionWorld, p: &[f32; 3], y: f32) {
		self.pos = *p;
		self.yaw = y;
		// A teleport (respawn, spawn): search every chunk, not the neighbourhood of the
		// old one — at a hairpin the lane may belong to a chunk far away in the ring, and
		// grounding the car against the wrong chunks lets it fall through the road.
		self.chunk = world.chunk_at(self.pos[0], self.pos[2], -1);
		if let Some(hit) = world.ground(self.pos[0], self.pos[2], self.pos[1] + 20.0, self.chunk) {
			self.pos[1] = hit.y;
		}
		self.vel = [0.0; 3];
		self.up = [0.0, 1.0, 0.0];
		self.yaw_rate = 0.0;
		self.steer = 0.0;
		self.airborne = false;
		self.airtime = 0.0;
		self.wheel_speed = [0.0; 2];
		self.gear = 1;
		self.suspension = None;
	}

	/// The car's axes in game coordinates: right, up, forward.
	pub fn axes(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
		// Heading on the ground plane, tilted to the ground's normal.
		let up = &self.up;
		let f = [self.yaw.sin(), 0.0, self.yaw.cos()];
		let d = f[0] * up[0] + f[1] * up[1] + f[2] * up[2];
		let mut forward = [0f32; 3];
		let mut u = [0f32; 3];
		for k in 0..3 {
			forward[k] = f[k] - up[k] * d;
		}
		let l = (forward[0] * forward[0] + forward[1] * forward[1] + forward[2] * forward[2]).sqrt();
		for k in 0..3 {
			forward[k] /= if l > 0.0 { l } else { 1.0 };
			u[k] = up[k];
		}
		let right = [
			u[1] * forward[2] - u[2] * forward[1],
			u[2] * forward[0] - u[0] * forward[2],
			u[0] * forward[1] - u[1] * forward[0],
		];
		(right, u, forward)
	}

	pub fn speed_kmh(&self) -> f32 {
		(self.vel[0] * self.vel[0] + self.vel[2] * self.vel[2]).sqrt() * 3.6
	}

	fn chassis(&self) -> Option<Chassis> {
		let s = &self.spec;
		let (lo, hi) = s.hull?;
		let mut centre = [0f32; 3];
		let mut size = [0f32; 3];
		for k in 0..3 {
			centre[k] = (lo[k] + hi[k]) / 2.0 + s.mass_centre[k];
			size[k] = (hi[k] - lo[k]) / UNITS;
		}
		let mut at = [[0f32; 2]; 4];
		for (i, p) in at.iter_mut().enumerate() {
			let w = if i < 2 { &s.wheel_front } else { &s.wheel_rear };
			let x = if i % 2 == 0 { -w[0].abs() } else { w[0].abs() };
			*p = [(x - centre[0]) / UNITS, (w[2] - centre[2]) / UNITS];
		}
		let plate = |a: f32, b: f32| s.mass * (a * a + b * b) / 12.0;
		if self.sliding {
			// Traffic: a plain body lying on the road, its mass centre in its middle (the
			// -10 FUN_0042a3d0 gives FUN_004a9130 is never read) and its inertia its own.
			let middle = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
			let ground = lo[1];
			let side_lever = (ground - middle[1]) / UNITS;
			let inertia = [plate(size[1], size[2]), plate(size[0], size[1])];
			return Some(Chassis {
				centre: middle,
				ground,
				at: [[0.0; 2]; 4],
				lever: 0.0,
				side_lever,
				travel: 0.0,
				inertia,
			});
		}
		Some(Chassis {
			centre,
			ground: s.wheel_front[1] - s.wheel_radius,
			at,
			lever: (s.wheel_front[1] - centre[1]) / UNITS,
			side_lever: (s.wheel_front[1] - s.wheel_radius - centre[1]) / UNITS,
			travel: max((s.wheel_radius - s.wheel_front[1] + lo[1]) / UNITS, 0.05),
			inertia: [PITCH_INERTIA_FACTOR * plate(size[1], size[2]), ROLL_INERTIA_FACTOR * plate(size[0], size[1])],
		})
	}

	/// The body standing still on flat ground.
	fn rest(&self, c: &Chassis) -> Suspension {
		let weight = self.spec.mass * GRAVITY * (1.0 + self.spec.extra_gravity);
		let [front, rear] = [c.at[0][1], c.at[2][1]];
		let base = front - rear;
		if base.abs() < 0.1 {
			return Suspension::default();
		}
		let closed = [-rear / base, front / base].map(|share| weight * share).map(|f| min(f, 2.0 * SPRING_MAX));
		let closed = [0, 1].map(|k| min(closed[k] / (2.0 * max(self.spec.spring[k], 1.0)), c.travel));
		let pitch = (closed[1] - closed[0]) / base;
		Suspension::tipped(-closed[0] - pitch * front, pitch, 0.0)
	}

	/// The suspension now: at rest before the first step, None without a hull.
	pub fn sprung(&self) -> Option<Suspension> {
		let c = self.chassis()?;
		Some(self.suspension.unwrap_or_else(|| self.rest(&c)))
	}

	/// How far each wheel on the ground is closed (up into the body), m: front left and
	/// right, rear. Negative: it hangs out. None for a body on its side or its roof.
	fn closed(&self, c: &Chassis, s: &Suspension) -> Option<[f32; 4]> {
		if self.sliding {
			return None;
		}
		let upright = s.upright();
		(upright > 0.3).then(|| c.at.map(|[x, z]| (c.lever - s.heave - s.turned([x, c.lever, z])[1]) / upright))
	}

	/// The springs' and stabilisers' upward push on the body at each wheel, N, the ground
	/// under them rising at `rising` m/s. A wheel holds the body down by no more than its
	/// own weight: then it leaves the ground and hangs from its spring.
	fn spring_forces(&self, c: &Chassis, s: &Suspension, rising: f32) -> [f32; 4] {
		if self.sliding {
			return [0.0; 4];
		}
		let hanging = -WHEEL_MASS * GRAVITY;
		let Some(mut closed) = self.closed(c, s) else {
			return [hanging; 4];
		};
		let mut own = [0f32; 4];
		for i in 0..4 {
			let (k, [x, z]) = (i / 2, c.at[i]);
			let opening = clamp(s.heave_speed - rising + s.pitch_rate * z - s.roll_rate * x, -5.0, 5.0);
			// 0.2: VDYNS' damping times it while the spring closes (FUN_00429710).
			let damp = self.spec.damping[k] * if opening < 0.0 { 0.2 } else { 1.0 };
			own[i] = clamp(closed[i] * self.spec.spring[k] - opening * damp, -SPRING_MAX, SPRING_MAX);
		}
		let push = |closed: &[f32; 4], i: usize| own[i] + (closed[i] - closed[i ^ 1]) * self.spec.stabiliser[i / 2];
		// In the air the whole car falls together (see step).
		if self.airborne {
			return [0, 1, 2, 3].map(|i| push(&closed, i));
		}
		let up = [0, 1, 2, 3].map(|i| push(&closed, i) < hanging);
		for i in (0..4).filter(|&i| up[i]) {
			// Where its spring and the stabiliser hold its weight.
			let (spring, bar) = (self.spec.spring[i / 2], self.spec.stabiliser[i / 2]);
			let other = if up[i ^ 1] { 0.0 } else { closed[i ^ 1] };
			closed[i] = (bar * other + hanging) / max(spring + bar, 1.0);
		}
		[0, 1, 2, 3].map(|i| if up[i] { hanging } else { max(push(&closed, i), hanging) })
	}

	/// What each axle presses on the ground, N: its wheels' weight and its springs.
	fn axle_loads(&self) -> Option<[f32; 2]> {
		let c = self.chassis()?;
		let s = self.sprung()?;
		let f = self.spring_forces(&c, &s, self.vel[1]);
		let on_road = f.map(|f| max(WHEEL_MASS * GRAVITY + f, 0.0));
		Some([on_road[0] + on_road[1], on_road[2] + on_road[3]])
	}

	/// Moves the sprung body a step. The wheels went from height `was` to pos, and the
	/// tyres pushed the car by `accel` (right, forward; m/s2).
	fn ride(&mut self, was: f32, accel: [f32; 2], dt: f32) {
		let Some(c) = self.chassis() else {
			return;
		};
		let rising = (self.pos[1] - was) / UNITS / dt;
		let mut s = self.suspension.unwrap_or_else(|| self.rest(&c));
		let f = self.spring_forces(&c, &s, rising);
		let mass = max(self.spec.mass, 1.0);
		let weight = mass * GRAVITY;
		let mut lift = -weight * (1.0 + self.spec.extra_gravity);
		// The mass centre lies about as low as the tyres' feet, so a bend hardly leans the
		// body; it is under the axles, so the brake lifts the nose. A body come up off the
		// road has them further under it.
		let up = max(s.heave, 0.0);
		let mut turn = [-(c.lever - up) * mass * accel[1], (c.side_lever - up) * mass * accel[0]];
		turn[0] += self.counter_torque;
		for i in 0..4 {
			let at = s.turned([c.at[i][0], c.lever, c.at[i][1]]);
			lift += f[i];
			turn[0] += f[i] * at[2];
			turn[1] -= f[i] * at[0];
		}
		s.heave_speed = (s.heave_speed + lift / mass * dt) * (1.0 - SPEED_DAMP * dt);
		s.pitch_rate = (s.pitch_rate + turn[0] / c.inertia[0] * dt) * (1.0 - ROT_DAMP * dt);
		s.roll_rate = (s.roll_rate + turn[1] / c.inertia[1] * dt) * (1.0 - ROT_DAMP * dt);
		// A kerb is a step, not a ramp: a body on its floor climbs it, but is only thrown as
		// fast as the slope under it rises.
		let slope = -(self.vel[0] * self.up[0] + self.vel[2] * self.up[2]) / max(self.up[1], 0.5);
		let throws = if self.sliding { min(rising, max(slope, 0.0)) } else { rising };
		self.lie(&c, &mut s, throws, dt);
		s.heave += (s.heave_speed - rising) * dt;
		// It turns about its mass centre.
		let ahead = self.mass_ahead() * UNITS;
		let [x, z] = self.mass_point();
		self.yaw += s.turn_on(dt);
		(self.pos[0], self.pos[2]) = (x - self.yaw.sin() * ahead, z - self.yaw.cos() * ahead);
		s.heave = max(s.heave, -4.0);
		if 4.0 < s.heave {
			(s.heave, s.heave_speed) = (4.0, rising);
		}
		self.suspension = Some(s);
	}

	/// The body on the ground: on wheels closed all the way, or on its own points when it
	/// has tipped, which rub on the road.
	fn lie(&mut self, c: &Chassis, s: &mut Suspension, rising: f32, dt: f32) {
		// Each: right, up and forward of the mass centre, how deep, and its friction.
		let mut on: Vec<([f32; 3], f32, f32)> = Vec::new();
		if let Some(closed) = self.closed(c, s) {
			for (i, closed) in closed.into_iter().enumerate() {
				if closed > c.travel {
					on.push((s.turned([c.at[i][0], c.lever, c.at[i][1]]), closed - c.travel, 0.0));
				}
			}
		}
		if !self.airborne {
			let road = c.side_lever - s.heave;
			// Traffic on its floor rubs as it slides (see slide).
			let friction = if self.sliding && s.upright() > LEVEL { 0.0 } else { HULL_FRICTION };
			for p in &self.spec.corners {
				let at = s.turned([0, 1, 2].map(|k| (p[k] - c.centre[k]) / UNITS));
				// Within 2 mm it still lies on it.
				if at[1] < road + 0.002 {
					on.push((at, max(road - at[1], 0.0), friction));
				}
			}
		}
		if on.is_empty() {
			return;
		}
		let mass = max(self.spec.mass, 1.0);
		let [ip, ir] = c.inertia;
		let iy = self.yaw_inertia();
		let (sin, cos) = self.yaw.sin_cos();
		let mut vf = self.vel[0] * sin + self.vel[2] * cos;
		let mut vl = self.vel[0] * cos - self.vel[2] * sin;
		let mut held = vec![[0f32; 3]; on.len()];
		for _ in 0..8 {
			for (([x, y, z], _, friction), held) in on.iter().zip(&mut held) {
				let sinking = s.heave_speed - rising + s.pitch_rate * z - s.roll_rate * x;
				let n = max(held[1] - sinking / (1.0 / mass + z * z / ip + x * x / ir), 0.0);
				let j = n - held[1];
				held[1] = n;
				s.heave_speed += j / mass;
				s.pitch_rate += j * z / ip;
				s.roll_rate -= j * x / ir;
				let reach = friction * n;
				let across = vl + self.yaw_rate * z + s.roll_rate * y;
				let want = clamp(held[0] - across / (1.0 / mass + y * y / ir + z * z / iy), -reach, reach);
				let j = want - held[0];
				held[0] = want;
				vl += j / mass;
				s.roll_rate += j * y / ir;
				self.yaw_rate += j * z / iy;
				let along = vf - self.yaw_rate * x - s.pitch_rate * y;
				let want = clamp(held[2] - along / (1.0 / mass + y * y / ip + x * x / iy), -reach, reach);
				let j = want - held[2];
				held[2] = want;
				vf += j / mass;
				s.pitch_rate -= j * y / ip;
				self.yaw_rate -= j * x / iy;
			}
		}
		self.vel[0] = sin * vf + cos * vl;
		self.vel[2] = cos * vf - sin * vl;
		// Out of the ground, at most 5 m/s.
		s.heave += min(on.iter().fold(0.0, |d, o| max(d, o.1)), 5.0 * dt);
	}

	/// The body's axes and the model origin's place in the world, over wheels standing at
	/// pos with these axes, and each wheel's height in the model (front, rear: left, right),
	/// dm. Without a suspension the model stands on the ground itself.
	#[allow(clippy::type_complexity)]
	pub fn body_pose(
		&self,
		(right, up, fwd): ([f32; 3], [f32; 3], [f32; 3]),
		pos: [f32; 3],
		s: Option<Suspension>,
	) -> (([f32; 3], [f32; 3], [f32; 3]), [f32; 3], [f32; 4]) {
		let spec = &self.spec;
		let base = [spec.wheel_front[1], spec.wheel_rear[1]];
		let (Some(c), Some(s)) = (self.chassis(), s) else {
			let wheels = [base[0], base[0], base[1], base[1]].map(|y| y + spec.wheel_radius);
			return ((right, up, fwd), pos, wheels);
		};
		let turned = |x: f32, y: f32, z: f32| {
			let [x, y, z] = s.turned([x, y, z]);
			let mut w = [0f32; 3];
			for k in 0..3 {
				w[k] = right[k] * x + up[k] * y + fwd[k] * z;
			}
			w
		};
		let axes = (turned(1.0, 0.0, 0.0), turned(0.0, 1.0, 0.0), turned(0.0, 0.0, 1.0));
		// The wheels' centres are the model's own points (FUN_004a2590), so the model's
		// origin stands a wheel radius up, less their height in it; it turns about the mass
		// centre.
		let m = c.centre;
		let lift = s.heave * UNITS - c.ground;
		let off = turned(-m[0], -m[1], -m[2]);
		let mut origin = [0f32; 3];
		for k in 0..3 {
			origin[k] = pos[k] + right[k] * m[0] + up[k] * (m[1] + lift) + fwd[k] * m[2] + off[k];
		}
		// FUN_00435a70: a wheel shows at most 5 from its place.
		let closed = self.closed(&c, &s).unwrap_or([-1.0; 4]);
		// One off the ground hangs where its spring lets it.
		let hangs =
			|i: usize| if self.airborne { -5.0 } else { -WHEEL_MASS * GRAVITY / max(spec.spring[i / 2], 1.0) * UNITS };
		let wheels = [0, 1, 2, 3].map(|i| base[i / 2] + clamp(closed[i] * UNITS, max(hangs(i), -5.0), 5.0));
		(axes, origin, wheels)
	}

	/// How far up the body's own up points: 1 on its wheels, -1 on its roof.
	pub fn upright(&self) -> f32 {
		let Some(s) = &self.suspension else { return self.up[1] };
		let (right, up, fwd) = self.axes();
		let [x, y, z] = s.turned([0.0, 1.0, 0.0]);
		right[1] * x + up[1] * y + fwd[1] * z
	}

	/// How much of gravity pulls the car along a level direction, down the slope it is on.
	fn slope_pull(&self, x: f32, z: f32) -> f32 {
		if self.airborne { 0.0 } else { self.up[1] * (self.up[0] * x + self.up[2] * z) }
	}

	/// A box's radius of gyration about its upright axis, squared (m2), for traffic.
	fn box_gyration(&self) -> f32 {
		let (hw, hl) = (self.hull[0] / UNITS, self.hull[1] / UNITS);
		max((hw * hw + hl * hl) / 3.0, 0.01)
	}

	/// Makes it a traffic car, a plain body: its model's bounds, outermost points, and the
	/// heights it is touched at. It weighs what CAR_CFG.INI says and has no weight added.
	pub fn make_traffic(&mut self, bounds: ([f32; 3], [f32; 3]), corners: Vec<[f32; 3]>, bumpers: Option<[f32; 4]>) {
		let (lo, hi) = bounds;
		self.sliding = true;
		self.hull = [(hi[0] - lo[0]) / 2.0, (hi[2] - lo[2]) / 2.0];
		self.spec.hull = Some(bounds);
		self.spec.corners = corners;
		self.spec.bumpers = bumpers;
		self.spec.mass = self.spec.knock_mass;
		self.spec.extra_gravity = 0.0;
	}

	/// A traffic car's step before `step` (FUN_00428950). drive and side are what its
	/// actuator adds each physics step, m/s: forward, and at the middle of its rear end to
	/// the right. steered: the driver ran this frame, which takes a tenth of its sideways
	/// speed away and presses it down. Then the body rubs on the road at its four corners.
	pub fn slide(&mut self, drive: f32, side: f32, steered: bool, dt: f32) {
		let (sin, cos) = self.yaw.sin_cos();
		let mut vf = self.vel[0] * sin + self.vel[2] * cos;
		let mut vl = self.vel[0] * cos - self.vel[2] * sin;
		let (hw, hl) = (self.hull[0] / UNITS, self.hull[1] / UNITS);
		let k2 = self.box_gyration();
		// On its side or its roof nothing drives it (FUN_00428950 asks for 0.9).
		let upright = self.upright() >= 0.9;
		let (drive, side) = if upright { (drive, side) } else { (0.0, 0.0) };
		vf += drive + self.slope_pull(sin, cos) * GRAVITY * dt;
		vl += side + self.slope_pull(cos, -sin) * GRAVITY * dt;
		self.yaw_rate -= side * hl / k2;
		let mut press = GRAVITY * dt;
		if steered && upright {
			vl *= 0.9;
			press += 0.012 * vf.abs();
			if let Some(s) = &mut self.suspension {
				s.heave_speed -= 0.012 * vf.abs();
			}
		}
		let level = self.suspension.is_none_or(|s| s.upright() > LEVEL);
		// Thrown up off the road, it rubs on nothing.
		let clear = self.chassis().zip(self.suspension).is_some_and(|(c, s)| {
			let foot = |p: &[f32; 3]| s.turned([0, 1, 2].map(|k| (p[k] - c.centre[k]) / UNITS))[1];
			let lowest = self.spec.corners.iter().map(foot).fold(f32::INFINITY, min);
			lowest.is_finite() && lowest > c.side_lever - s.heave + 0.01
		});
		if !self.airborne && level && !clear {
			let reach = HULL_FRICTION * press / 4.0;
			let corners = [[-hw, hl], [hw, hl], [-hw, -hl], [hw, -hl]];
			let mut push = [[0f32; 2]; 4];
			for _ in 0..8 {
				for (c, held) in corners.iter().zip(&mut push) {
					let [x, z] = *c;
					let mut want = [
						held[0] - (vl + self.yaw_rate * z) / (1.0 + z * z / k2),
						held[1] - (vf - self.yaw_rate * x) / (1.0 + x * x / k2),
					];
					let size = (want[0] * want[0] + want[1] * want[1]).sqrt();
					if size > reach {
						want = [want[0] * reach / size, want[1] * reach / size];
					}
					let j = [want[0] - held[0], want[1] - held[1]];
					vl += j[0];
					vf += j[1];
					self.yaw_rate += (j[0] * z - j[1] * x) / k2;
					*held = want;
				}
			}
			// The road rubs under its mass centre: that tips it.
			if let (Some(c), Some(s)) = (self.chassis(), &mut self.suspension) {
				let [across, along] = [0, 1].map(|k| push.iter().map(|p| p[k]).sum::<f32>() * self.spec.mass);
				s.roll_rate += c.side_lever * across / c.inertia[1];
				s.pitch_rate -= c.side_lever * along / c.inertia[0];
			}
		}
		self.vel[0] = sin * vf + cos * vl;
		self.vel[2] = cos * vf - sin * vl;
	}

	/// The gear (0-based) the engine pulls in with its wheels turning at these speeds in all
	/// (the sum of the four, rad/s): FUN_004a2f70, from the lowest up each time.
	fn drive_gear(&self, wheels: f32) -> usize {
		let s = &self.spec;
		let rpm = |g: usize| s.gears[g] * s.axle_ratio * wheels * 0.63661975 * 60.0;
		let mut g = 0;
		while g + 1 < s.gear_count as usize && rpm(g) > s.max_rpm {
			g += 1;
		}
		while g > 0 && rpm(g) < s.min_rpm {
			g -= 1;
		}
		g
	}

	/// The engine's torque on all wheels together at this throttle, N m (FUN_004a2f70).
	fn engine_torque(&self, throttle: f32) -> f32 {
		let s = &self.spec;
		let g = self.drive_gear(2.0 * (self.wheel_speed[0].abs() + self.wheel_speed[1].abs()));
		s.gears[g] * s.axle_ratio * s.hp * throttle * 447420.0 / (s.max_rpm * 6.2831855)
	}

	/// The brake's torque on the front and rear axles, N m (FUN_004a2f70, 4a30f5..4a3160):
	/// each wheel gets half its axle's brake power times its radius times 10000 at full
	/// pedal, twice that while the car rolls forward.
	fn brake_torque(&self, brake: f32, forward: f32) -> [f32; 2] {
		let s = &self.spec;
		let pedal = brake * 10000.0 * if forward > 0.0 { 2.0 } else { 1.0 };
		let k = -pedal * s.wheel_radius / UNITS;
		[s.brake_front * k, s.brake_rear * k]
	}

	/// The friction of an axle's tyres (FUN_00428c70, FUN_00427dd0); the ground's own is 1.
	fn tyre_friction(t: &[f32; 4], slip: f32, handbrake: bool) -> f32 {
		let c = (t[0] * 0.1 * slip + t[1] * 0.1 * (t[2] * slip).sin()) * 0.1 * t[3];
		let f = c.abs() + 0.8;
		if handbrake { f.min(2.0) } else { f }
	}

	/// FUN_00427e60: how far the car slides across its heading (vf forward, vl to the right,
	/// steer -1..1), for the front and the rear tyres.
	fn slips(vf: f32, vl: f32, steer: f32) -> [f32; 2] {
		if vf == 0.0 {
			return [0.0; 2];
		}
		let slide = (vl / vf).atan();
		[steer * 100.0 * 0.004 - slide, -slide]
	}

	/// How far the mass centre is in front of the car's middle, m.
	fn mass_ahead(&self) -> f32 {
		self.chassis().map_or(0.0, |c| c.centre[2] / UNITS)
	}

	/// The mass centre's place, x and z (game units); it is what `vel` moves.
	pub fn mass_point(&self) -> [f32; 2] {
		let d = self.mass_ahead() * UNITS;
		[self.pos[0] + self.yaw.sin() * d, self.pos[2] + self.yaw.cos() * d]
	}

	/// How far the front axle is before the mass centre and the rear one behind it, m.
	fn axles(&self) -> [f32; 2] {
		let d = self.mass_ahead();
		[self.spec.wheel_front[2].abs() / UNITS - d, self.spec.wheel_rear[2].abs() / UNITS + d]
	}

	/// About the upright axis, kg m2: the body as a plate over the wheels' footprint (Ipion
	/// has its hull), and the wheels.
	pub fn yaw_inertia(&self) -> f32 {
		if self.sliding {
			return self.spec.mass * self.box_gyration();
		}
		let [a, b] = self.axles();
		let half_width = max(self.spec.wheel_front[0], self.spec.wheel_rear[0]) / UNITS;
		YAW_INERTIA_FACTOR * self.spec.mass * (4.0 * half_width * half_width + (a + b) * (a + b)) / 12.0
			+ 2.0 * WHEEL_MASS * (2.0 * half_width * half_width + a * a + b * b)
	}

	/// How high over the mass centre something at r touches the body, m: at its side, at its
	/// front or rear. The mass centre is under the road, so a knock tilts it.
	fn touched(&self, r: [f32; 2]) -> [f32; 2] {
		let (Some(b), Some(c), Some(s)) = (self.spec.bumpers, self.chassis(), self.suspension) else {
			return [0.0; 2];
		};
		let (sin, cos) = self.yaw.sin_cos();
		let (across, along) = (r[0] * cos - r[1] * sin, r[0] * sin + r[1] * cos);
		let side = b[if across < 0.0 { 2 } else { 3 }];
		let end = b[if along > 0.0 { 0 } else { 1 }];
		// Lower on a tipped car.
		let upright = s.upright();
		[(side - c.centre[1]) / UNITS * upright, (end - c.centre[1]) / UNITS * upright]
	}

	/// The body's speed at a point (r: metres from its mass centre), where it is touched.
	pub fn speed_at(&self, r: [f32; 2]) -> [f32; 2] {
		let mut v = [self.vel[0] + self.yaw_rate * r[1], self.vel[2] - self.yaw_rate * r[0]];
		if let Some(s) = &self.suspension {
			let [side, end] = self.touched(r);
			let (sin, cos) = self.yaw.sin_cos();
			let (across, along) = (s.roll_rate * side, -s.pitch_rate * end);
			v[0] += across * cos + along * sin;
			v[1] += along * cos - across * sin;
		}
		v
	}

	/// How far a unit of impulse along d at r changes the speed there; mass in kg.
	pub fn give(&self, r: [f32; 2], d: [f32; 2], mass: f32) -> f32 {
		let arm = r[1] * d[0] - r[0] * d[1];
		let flat = 1.0 / mass + arm * arm / (self.yaw_inertia() * mass / self.spec.mass);
		let Some(c) = self.chassis() else { return flat };
		let (sin, cos) = self.yaw.sin_cos();
		let (across, along) = (d[0] * cos - d[1] * sin, d[0] * sin + d[1] * cos);
		let a = self.touched(r);
		flat + a[0] * a[0] * across * across / c.inertia[1] + a[1] * a[1] * along * along / c.inertia[0]
	}

	/// An impulse j (kg m/s) at r: it pushes the car, turns it and tilts it.
	pub fn knock(&mut self, r: [f32; 2], j: [f32; 2], mass: f32) {
		self.vel[0] += j[0] / mass;
		self.vel[2] += j[1] / mass;
		self.yaw_rate += (r[1] * j[0] - r[0] * j[1]) / (self.yaw_inertia() * mass / self.spec.mass);
		let [side, end] = self.touched(r);
		let (sin, cos) = self.yaw.sin_cos();
		if let (Some(c), Some(s)) = (self.chassis(), &mut self.suspension) {
			s.roll_rate += side * (j[0] * cos - j[1] * sin) / c.inertia[1];
			s.pitch_rate -= end * (j[0] * sin + j[1] * cos) / c.inertia[0];
		}
	}

	/// The highest ground wheel i can stand on: half a metre over where the car's slope has
	/// it (`rise` over pos), or over where it stood. At speed the car's tilt comes after
	/// its front wheels, which would find the road under a ramp instead.
	fn wheel_top(&self, i: usize, rise: f32) -> f32 {
		self.pos[1] + 5.0 + max(rise, min(self.wheel_rise[i], rise + 10.0))
	}

	pub fn step(&mut self, world: &CollisionWorld, inp: &CarInput, dt: f32) {
		// The body and its four wheels.
		let body = self.spec.mass;
		let m = body + 4.0 * WHEEL_MASS;
		let inertia = self.yaw_inertia();
		let ahead = self.mass_ahead();
		let [a, b] = self.axles();
		let wheelbase = a + b;
		let gravity = GRAVITY * (1.0 + self.spec.extra_gravity * body / m);
		let radius = self.spec.wheel_radius / UNITS;
		// forward
		let mut fx = self.yaw.sin();
		let mut fz = self.yaw.cos();
		// right
		let mut rx = self.yaw.cos();
		let mut rz = -self.yaw.sin();
		// forward speed
		let mut vf = self.vel[0] * fx + self.vel[2] * fz;
		// sideways speed, to the right
		let mut vl = self.vel[0] * rx + self.vel[2] * rz;

		self.airtime = if self.airborne { self.airtime + dt } else { 0.0 };
		self.steer = inp.steer * MAX_STEER;

		// The turbo (FUN_00428c70): full throttle, and a push while under 60 m/s and not
		// long off the ground.
		if inp.turbo && vf < 60.0 && self.airtime <= 0.5 {
			vf += (vf.abs() * 0.025 + 0.5) * 25.0 * self.spec.knock_mass / m * dt;
		}

		// The wheels (FUN_004a2f70). The brake's torque takes the place of the engine's,
		// always backwards, so it also reverses the car; the handbrake locks the rear ones.
		// Neither turns a wheel faster than the top speed.
		let torque = if inp.brake > 0.0 {
			self.brake_torque(inp.brake, vf)
		} else {
			let t = self.engine_torque(if inp.turbo { 1.0 } else { inp.throttle });
			[self.spec.front_share * t, (1.0 - self.spec.front_share) * t]
		};
		if inp.brake > 0.0 {
			self.counter_torque = COUNTER_TORQUE * (torque[0] + torque[1]);
		}
		let locked = [false, inp.handbrake];
		// An axle's two wheels.
		let axle_inertia = 2.0 * WHEEL_INERTIA * radius * radius;
		let fastest = self.spec.top_speed / 3.6 / radius;
		for k in 0..2 {
			let w = &mut self.wheel_speed[k];
			if locked[k] {
				*w = 0.0;
				continue;
			}
			*w *= 1.0 - ROT_DAMP * dt;
			let turned = *w + torque[k] / axle_inertia * dt;
			*w = if torque[k] > 0.0 {
				max(*w, min(turned, fastest))
			} else if torque[k] < 0.0 {
				min(*w, max(turned, -fastest))
			} else {
				*w
			};
		}

		let loads = self.axle_loads();
		let mut accel = [0.0f32; 2];
		let was = self.pos[1];

		if inp.hold && !self.airborne {
			vf = 0.0;
			vl = 0.0;
			self.yaw_rate = 0.0;
			self.wheel_speed = [0.0; 2];
		} else if !self.airborne && !self.sliding {
			// Each axle's friction stops its wheels sliding over the ground, as far as it
			// reaches: along and across the wheels together.
			vf += self.slope_pull(fx, fz) * gravity * dt;
			vl += self.slope_pull(rx, rz) * gravity * dt;
			let slip = Self::slips(vf, vl, inp.steer);
			// What the axles press on the ground with: by their springs, or by where they
			// are under a car without them.
			let load = m * gravity * dt;
			let grip = [
				Self::tyre_friction(&self.spec.tyre_f, slip[0], inp.handbrake),
				Self::tyre_friction(&self.spec.tyre_r, slip[1], inp.handbrake),
			];
			let reach = loads.map_or([grip[0] * load * b / wheelbase, grip[1] * load * a / wheelbase], |n| {
				[grip[0] * n[0] * dt, grip[1] * n[1] * dt]
			});
			let at = [a, -b];
			let angle = [self.steer, 0.0];
			let mut push = [[0f32; 2]; 2];
			for _ in 0..8 {
				for k in 0..2 {
					// The wheel's directions (along, across), to the right and forward.
					let (sin, cos) = angle[k].sin_cos();
					let dirs = [[sin, cos], [cos, -sin]];
					let side = vl + at[k] * self.yaw_rate;
					let roll = if locked[k] { 0.0 } else { radius * radius / axle_inertia };
					let mut want = push[k];
					for (i, d) in dirs.iter().enumerate() {
						let (spin, give) = if i == 0 { (self.wheel_speed[k] * radius, roll) } else { (0.0, 0.0) };
						let sliding = side * d[0] + vf * d[1] - spin;
						want[i] -= sliding / (1.0 / m + at[k] * at[k] * d[0] * d[0] / inertia + give);
					}
					let size = (want[0] * want[0] + want[1] * want[1]).sqrt();
					if size > reach[k] {
						want[0] *= reach[k] / size;
						want[1] *= reach[k] / size;
					}
					for (i, d) in dirs.iter().enumerate() {
						let j = want[i] - push[k][i];
						vl += j * d[0] / m;
						vf += j * d[1] / m;
						self.yaw_rate += j * d[0] * at[k] / inertia;
						if i == 0 && !locked[k] {
							self.wheel_speed[k] -= j * radius / axle_inertia;
						}
					}
					push[k] = want;
				}
			}
			for k in 0..2 {
				let (sin, cos) = angle[k].sin_cos();
				accel[0] += (push[k][0] * sin + push[k][1] * cos) / m / dt;
				accel[1] += (push[k][0] * cos - push[k][1] * sin) / m / dt;
			}
		}
		vf *= 1.0 - SPEED_DAMP * dt;
		vl *= 1.0 - SPEED_DAMP * dt;
		self.yaw_rate *= 1.0 - ROT_DAMP * dt;
		self.vel[0] = fx * vf + rx * vl;
		self.vel[2] = fz * vf + rz * vl;
		self.yaw += self.yaw_rate * dt;
		// It turns about its mass centre.
		self.pos[0] += (fx - self.yaw.sin()) * ahead * UNITS;
		self.pos[2] += (fz - self.yaw.cos()) * ahead * UNITS;
		fx = self.yaw.sin();
		fz = self.yaw.cos();
		rx = self.yaw.cos();
		rz = -self.yaw.sin();
		self.pos[0] += self.vel[0] * UNITS * dt;
		self.pos[2] += self.vel[2] * UNITS * dt;

		// Walls: a circle at the front and one at the back.
		self.chunk = world.chunk_at(self.pos[0], self.pos[2], self.chunk);
		let half = max(self.spec.wheel_front[0], self.spec.wheel_rear[0]) + 2.0;
		self.touching_wall = false;
		// Each: where it is, the wall's normal, the speed to end at, and the impulses into
		// and along the wall so far.
		let mut contacts: Vec<([f32; 2], [f32; 2], f32, [f32; 2])> = Vec::new();
		// Both ends are looked at before either is pushed out, or a car flat against a wall
		// would touch it with one.
		let start = self.pos;
		for from in [Some(start), None] {
			for off in [self.spec.wheel_front[2].abs(), -self.spec.wheel_rear[2].abs()] {
				let pos = from.unwrap_or(self.pos);
				let mut cx = pos[0] + fx * off;
				let mut cz = pos[2] + fz * off;
				// That end's own height: a ramp's sides and back are under a car on it.
				let rise = -(self.up[0] * fx + self.up[2] * fz) / max(self.up[1], 0.5) * off;
				let wheel = if off > 0.0 { 0 } else { 2 };
				let top = max(self.wheel_top(wheel, rise), self.wheel_top(wheel + 1, rise));
				// Just past an edge there is no ground: the height it left.
				let mut y = top - 5.0 - self.pos[1] + pos[1];
				if let Some(g) = world.ground(cx, cz, top, self.chunk) {
					y = max(y, g.y);
				}
				// On a slope the road is higher where the circle ends.
				y += min(self.up[0].hypot(self.up[2]) / max(self.up[1], 0.5) * half, 4.0);
				let Some(mut n) = world.push_out(&mut cx, &mut cz, half, y + 4.0, y + 12.0, self.chunk) else {
					continue;
				};
				self.touching_wall = true;
				if from.is_none() {
					self.pos[0] = cx - fx * off;
					self.pos[2] = cz - fz * off;
					continue;
				}
				let nl = (n[0] * n[0] + n[1] * n[1]).sqrt();
				if nl > 0.0 {
					n[0] /= nl;
					n[1] /= nl;
					// Where the circle touches the wall.
					let arm = off - ahead * UNITS;
					let r = [(fx * arm - n[0] * half) / UNITS, (fz * arm - n[1] * half) / UNITS];
					let v = self.speed_at(r);
					let into = v[0] * n[0] + v[1] * n[1];
					self.wall_hit = max(self.wall_hit, -into);
					contacts.push((r, n, max(-RESTITUTION * into, 0.0), [0.0; 2]));
				}
			}
		}
		// Both ends together, for a car hitting it flat.
		for _ in 0..8 {
			for (r, n, away, push) in &mut contacts {
				let mass = self.spec.mass;
				let t = [-n[1], n[0]];
				let v = self.speed_at(*r);
				let knock = max(push[0] + (*away - v[0] * n[0] - v[1] * n[1]) / self.give(*r, *n, mass), 0.0);
				// Sliding along the wall rubs, as hard as the knock allows.
				let along = v[0] * t[0] + v[1] * t[1];
				let rub =
					clamp(push[1] - along / self.give(*r, t, mass), -WALL_FRICTION * knock, WALL_FRICTION * knock);
				let j = [knock - push[0], rub - push[1]];
				self.knock(*r, [n[0] * j[0] + t[0] * j[1], n[1] * j[0] + t[1] * j[1]], mass);
				*push = [knock, rub];
			}
		}

		// The ground under the four wheels.
		let fw = self.spec.wheel_front[2];
		let rw = self.spec.wheel_rear[2];
		let hx = max(self.spec.wheel_front[0], 4.0);
		let pts: [[f32; 2]; 4] = [[-hx, fw], [hx, fw], [-hx, rw], [hx, rw]];
		let mut h = [0f32; 4];
		let mut hit = [false; 4];
		let mut found = 0;
		let mut sum_y = 0.0f32;
		let mut grass = 0;
		// A wheel steps up at most half a metre from where the car's slope has it; more is a
		// wall. (From the car's middle, the outer front wheel would lose a steep banked ramp
		// and find the road below it.)
		let top = self.pos[1] + 5.0;
		let lean = [self.up[0], self.up[2]].map(|u| u / max(self.up[1], 0.5));
		for i in 0..4 {
			let x = self.pos[0] + rx * pts[i][0] + fx * pts[i][1];
			let z = self.pos[2] + rz * pts[i][0] + fz * pts[i][1];
			let rise = -(lean[0] * (x - self.pos[0]) + lean[1] * (z - self.pos[2]));
			if let Some(g) = world.ground(x, z, self.wheel_top(i, rise), self.chunk) {
				h[i] = g.y;
				hit[i] = true;
				found += 1;
				sum_y += g.y;
				grass += (g.list != 0) as i32;
			}
		}
		// With one side off a ramp or a ledge, the body's floor rests on the edge and the wheels
		// of that side hang.
		let clear = self.spec.hull.map_or(2.0, |(lo, _)| max(lo[1], 1.0));
		for i in [0, 2] {
			let (high, low) = if h[i] > h[i + 1] { (i, i + 1) } else { (i + 1, i) };
			if !(hit[high] && hit[low]) || h[high] - h[low] <= clear {
				continue;
			}
			let feet = h[high];
			for part in [0.25, 0.5, 0.75] {
				let across = pts[high][0] + (pts[low][0] - pts[high][0]) * part;
				let x = self.pos[0] + rx * across + fx * pts[i][1];
				let z = self.pos[2] + rz * across + fz * pts[i][1];
				if let Some(g) = world.ground(x, z, feet + clear, self.chunk) {
					h[low] = max(h[low], min(feet, feet + (g.y - clear - feet) / part));
				}
			}
			sum_y = h.iter().zip(hit).filter(|(_, hit)| *hit).map(|(h, _)| h).sum();
		}
		if found == 0 {
			// A narrow patch or the crest of a ramp under the middle only: keep riding the
			// ground there instead of dropping the car through the floor.
			if let Some(g) = world.ground(self.pos[0], self.pos[2], top, self.chunk) {
				h = [g.y; 4];
				found = 1;
				sum_y = g.y;
				grass = (g.list != 0) as i32;
			} else if !self.airborne
				&& let Some(g) = world.ground(self.pos[0], self.pos[2], self.pos[1] + 60.0, self.chunk)
			{
				// Already just under a surface after a sharp step: put the wheels back on it.
				h = [g.y; 4];
				found = 1;
				sum_y = g.y;
				grass = (g.list != 0) as i32;
			}
		}
		if found == 0 {
			// Off the world: back onto the road.
			self.airborne = true;
			self.vel[1] -= gravity * dt;
			self.pos[1] += self.vel[1] * UNITS * dt;
			self.ride(was, accel, dt);
			return;
		}
		self.on_grass = grass * 2 > found;
		let ground_y = sum_y / found as f32;
		// Missing wheel points ride at the average ground height rather than dragging the
		// whole car down by 20 units (which used to sink it through the road at an edge).
		for i in 0..4 {
			if !hit[i] {
				h[i] = ground_y;
			}
		}
		if self.pos[1] > ground_y + 1.5 {
			self.airborne = true;
			self.vel[1] -= gravity * dt;
			self.pos[1] += self.vel[1] * UNITS * dt;
			if self.pos[1] <= ground_y {
				self.pos[1] = ground_y;
				self.vel[1] = 0.0;
			}
		} else {
			self.airborne = false;
			// Follow the ground; leaving a crest faster than gravity pulls means flying.
			let climb = (ground_y - self.pos[1]) / UNITS / dt;
			self.vel[1] = climb;
			self.pos[1] = ground_y;
		}
		self.wheel_rise = if self.airborne { [0.0; 4] } else { h.map(|h| h - ground_y) };
		self.ride(was, accel, dt);
		// Tilt to the plane through the wheels.
		let wx =
			if (pts[1][0] - pts[0][0]).abs() > 0.0 { ((h[1] + h[3]) - (h[0] + h[2])) / 2.0 / (2.0 * hx) } else { 0.0 };
		let wz = if (fw - rw) != 0.0 { ((h[0] + h[1]) - (h[2] + h[3])) / 2.0 / (fw - rw) } else { 0.0 };
		// up = normalize(-wx * right - wz * forward + y)
		let target_up = [-wx * rx - wz * fx, 1.0, -wx * rz - wz * fz];
		let l = (target_up[0] * target_up[0] + target_up[1] * target_up[1] + target_up[2] * target_up[2]).sqrt();
		for k in 0..3 {
			self.up[k] += (target_up[k] / l - self.up[k]) * min(1.0, dt * 12.0);
		}

		// The gear and rpm for the sound and the dashboard, the rpm scaled from the top gear
		// at the top speed; the engine pulls in drive_gear's.
		self.wheel_spin += vf * UNITS * dt / self.spec.wheel_radius;
		let v_top = self.spec.top_speed / 3.6;
		let gears = self.spec.gears;
		let gear_count = self.spec.gear_count.max(1);
		let max_rpm = self.spec.max_rpm;
		let rpm_in = |g: i32| {
			vf.abs() / v_top.max(0.1) * max_rpm * gears[(g - 1) as usize] / gears[(gear_count - 1) as usize].max(0.1)
		};
		while self.gear < gear_count && rpm_in(self.gear) > max_rpm {
			self.gear += 1;
		}
		while self.gear > 1 && rpm_in(self.gear) < self.spec.min_rpm {
			self.gear -= 1;
		}
		self.rpm = clamp(rpm_in(self.gear.max(1)), 0.0, max_rpm * 1.5);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engine::collision::CollisionWorld;
	use crate::engine::mesh::{Mesh, MeshVertex};
	use crate::engine::road::Road;

	/// Stage 8's jump ramp: a slope 1.3 m high with upright sides and back. Its own faces
	/// don't stop a car that drives up it, but they do stop one that comes from behind.
	#[test]
	fn a_ramp_does_not_block_the_car_on_it() {
		let ramp = |world: &mut CollisionWorld| {
			let v = |x: f32, y: f32, z: f32| MeshVertex { x, y, z, ..Default::default() };
			let m = Mesh {
				vertices: vec![
					v(-10.0, 0.0, 0.0),
					v(10.0, 0.0, 0.0),
					v(10.0, 13.0, 39.0),
					v(-10.0, 13.0, 39.0),
					v(-10.0, 0.0, 39.0),
					v(10.0, 0.0, 39.0),
				],
				indices: vec![0, 1, 2, 0, 2, 3, 0, 3, 4, 1, 5, 2, 4, 3, 2, 4, 2, 5],
				..Default::default()
			};
			world.add_mesh(&m, &[0.0; 3], &[0.0; 3], 0);
		};
		let mut world = plane(-9000.0, 9000.0, -9000.0, 9000.0, 0.0);
		ramp(&mut world);
		// Up to the ramp's edge the middle of the car is on it; past it one side still is.
		for (speed, x) in [
			(15.0, 0.0),
			(33.0, 0.0),
			(33.0, 1.0),
			(50.0, -1.0),
			(60.0, 0.0),
			(33.0, 6.0),
			(50.0, 3.0),
			(50.0, -8.0),
			(33.0, 12.0),
			(50.0, 12.0),
		] {
			let mut car = boxed_car();
			car.pos = [x, 0.0, -60.0];
			car.vel = [0.0, 0.0, speed];
			let (mut highest, mut foot) = (0.0f32, speed);
			for _ in 0..(20.0 / speed * 66.0) as i32 {
				car.step(&world, &CarInput::default(), 1.0 / 66.0);
				// Off the end, the back may still touch it on the way down.
				assert!(!car.touching_wall || car.pos[2] > 30.0, "{speed} {x}: {:?}", car.pos);
				if car.pos[2] < -20.0 {
					foot = forward(&car);
				}
				assert!(forward(&car) > 0.7 * foot, "{speed} {x}: {:?} from {foot}", car.vel);
				highest = highest.max(car.pos[1]);
			}
			assert!(highest > 9.0 && car.pos[2] > 60.0, "{speed} {x}: {highest} {:?}", car.pos);
		}
		let mut car = boxed_car();
		car.pos = [0.0, 0.0, 120.0];
		car.yaw = PI;
		car.vel = [0.0, 0.0, -20.0];
		let mut hit = false;
		for _ in 0..66 {
			car.step(&world, &CarInput::default(), 1.0 / 66.0);
			hit |= car.touching_wall;
		}
		assert!(hit && car.pos[2] > 39.0, "{:?}", car.pos);
	}

	fn plane(x0: f32, x1: f32, z0: f32, z1: f32, y: f32) -> CollisionWorld {
		let mut road = Road::default();
		road.chunks.push(Default::default());
		let mut world = CollisionWorld::default();
		world.build(&road);
		let v = |x: f32, z: f32| MeshVertex { x, y, z, ..Default::default() };
		let m = Mesh {
			vertices: vec![v(x0, z0), v(x1, z0), v(x1, z1), v(x0, z1)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&m, &[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0], 0);
		world
	}

	/// Only the left wheels are over the ground and the centre is beyond the edge: the
	/// missing wheels must not drag the average height (and the car) under the road.
	#[test]
	fn wheels_off_an_edge_do_not_sink_the_car() {
		let world = plane(-500.0, 0.0, -500.0, 500.0, 0.0);
		let mut car = Car { pos: [1.0, 0.0, 0.0], ..Default::default() };
		let inp = CarInput::default();
		for _ in 0..60 {
			car.step(&world, &inp, 0.01);
		}
		assert!(car.pos[1].abs() < 1.0, "car sank to y {}", car.pos[1]);
		assert!(!car.airborne);
	}

	/// Coasting up a slope takes a car's speed, and lets it roll back down.
	#[test]
	fn a_slope_slows_a_car_going_up_it() {
		let mut world = CollisionWorld::default();
		let mut road = Road::default();
		road.chunks.push(Default::default());
		world.build(&road);
		let v = |x: f32, z: f32| MeshVertex { x, y: 0.2 * z, z, ..Default::default() };
		let hill = Mesh {
			vertices: vec![v(-500.0, -5000.0), v(500.0, -5000.0), v(500.0, 5000.0), v(-500.0, 5000.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&hill, &[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0], 0);
		let l = (1.0f32 + 0.04).sqrt();
		let mut car = Car { up: [0.0, 1.0 / l, -0.2 / l], ..Default::default() };
		car.vel[2] = 10.0;
		for _ in 0..100 {
			car.step(&world, &CarInput::default(), 0.01);
		}
		assert!(car.vel[2] < 7.0, "still {} m/s", car.vel[2]);
		for _ in 0..600 {
			car.step(&world, &CarInput::default(), 0.01);
		}
		assert!(car.vel[2] < 0.0, "not rolling back: {} m/s", car.vel[2]);
	}

	/// Stage 6's motorway junction: a banked ramp climbs away over the road it left. The
	/// outer front wheel is over half a metre above the car's middle there, and must not
	/// find the road below instead.
	#[test]
	fn a_banked_ramp_carries_the_car_over_the_road_below() {
		let mut world = plane(-500.0, 500.0, -500.0, 5000.0, 0.0);
		let height = |x: f32, z: f32| 0.25 * x + 0.25 * z;
		let v = |x: f32, z: f32| MeshVertex { x, y: height(x, z), z, ..Default::default() };
		let ramp = Mesh {
			vertices: vec![v(-100.0, 100.0), v(100.0, 100.0), v(100.0, 2000.0), v(-100.0, 2000.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&ramp, &[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0], 0);
		let l = (1.0f32 + 2.0 * 0.25 * 0.25).sqrt();
		let mut car =
			Car { pos: [0.0, height(0.0, 200.0), 200.0], up: [-0.25 / l, 1.0 / l, -0.25 / l], ..Default::default() };
		car.spec.wheel_front = [8.39, 0.0, 12.36];
		car.spec.wheel_rear = [8.91, 0.0, -13.23];
		car.vel[2] = 20.0;
		for _ in 0..100 {
			car.step(&world, &CarInput::default(), 0.01);
			let deck = height(car.pos[0], car.pos[2]);
			assert!((car.pos[1] - deck).abs() < 2.0, "car at y {} where the ramp is {deck}", car.pos[1]);
		}
		assert!(car.pos[2] > 250.0, "car only got to z {}", car.pos[2]);
	}

	/// A narrow patch under the middle of the car, no wheel point on it: the centre keeps
	/// the car on the road instead of letting it fall through.
	#[test]
	fn the_centre_keeps_a_car_up_on_a_narrow_patch() {
		let world = plane(-5.0, 5.0, -5.0, 5.0, 0.0);
		let mut car = Car { pos: [0.0, 0.0, 0.0], ..Default::default() };
		let inp = CarInput::default();
		for _ in 0..60 {
			car.step(&world, &inp, 0.01);
		}
		assert!(car.pos[1].abs() < 1.0, "car fell through to y {}", car.pos[1]);
		assert!(!car.airborne);
	}

	/// A car on a wide flat road.
	fn run(car: &mut Car, inp: CarInput, seconds: f32) {
		let world = plane(-20000.0, 20000.0, -20000.0, 20000.0, 0.0);
		for _ in 0..(seconds / 0.01).round() as i32 {
			car.step(&world, &inp, 0.01);
		}
	}

	fn forward(car: &Car) -> f32 {
		car.vel[0] * car.yaw.sin() + car.vel[2] * car.yaw.cos()
	}

	#[test]
	fn a_traffic_car_gets_going_and_turns_by_its_rear() {
		let world = plane(-20000.0, 20000.0, -20000.0, 20000.0, 0.0);
		let mut car = Car { sliding: true, hull: [8.0, 20.0], ..Default::default() };
		let inp = CarInput::default();
		for _ in 0..200 {
			let go = if forward(&car) < 10.0 { 0.8 } else { -0.25 };
			car.slide(go, 0.0, true, 1.0 / 66.0);
			car.step(&world, &inp, 1.0 / 66.0);
		}
		assert!((forward(&car) - 10.0).abs() < 1.0, "{}", forward(&car));
		assert!(car.yaw.abs() < 1e-3);
		// The rear end pushed left: the nose goes right.
		for _ in 0..66 {
			let go = if forward(&car) < 10.0 { 0.8 } else { -0.25 };
			car.slide(go, -0.05, true, 1.0 / 66.0);
			car.step(&world, &inp, 1.0 / 66.0);
		}
		assert!(car.yaw > 0.1, "{}", car.yaw);
	}

	#[test]
	fn gears_go_by_the_wheels_and_the_rpm_limits() {
		let car = Car::default();
		// 2.8 * 3.8 * s * 0.63661975 * 60 passes 4000 rpm at 9.84 rad/s in all.
		assert_eq!(car.drive_gear(9.8), 0);
		assert_eq!(car.drive_gear(9.9), 1);
		assert_eq!(car.drive_gear(500.0), 4);
	}

	#[test]
	fn the_engine_pulls_by_its_gear_and_not_by_speed() {
		let mut car = Car::default();
		let first = car.engine_torque(1.0);
		assert!((first - 2.8 * 3.8 * 120.0 * 447420.0 / (4000.0 * 6.2831855)).abs() < 1.0);
		assert_eq!(car.engine_torque(0.5), first * 0.5);
		car.wheel_speed = [50.0, 50.0];
		let top = car.engine_torque(1.0);
		assert!((top / first - 0.8 / 2.8).abs() < 1e-4);
		car.wheel_speed = [100.0, 100.0];
		assert_eq!(car.engine_torque(1.0), top);
	}

	#[test]
	fn it_reaches_the_top_speed_and_no_more() {
		let mut car = Car::default();
		run(&mut car, CarInput { throttle: 1.0, ..Default::default() }, 20.0);
		assert!((car.speed_kmh() - 180.0).abs() < 2.0, "{}", car.speed_kmh());
		assert!(car.pos[0].abs() < 0.1 && car.yaw.abs() < 1e-4);
	}

	#[test]
	fn the_brake_stands_in_for_the_engine_and_then_reverses() {
		let mut car = Car { vel: [0.0, 0.0, 20.0], wheel_speed: [50.0, 50.0], ..Default::default() };
		run(&mut car, CarInput { throttle: 1.0, brake: 1.0, ..Default::default() }, 1.0);
		assert!(forward(&car) < 15.0, "{}", forward(&car));
		run(&mut car, CarInput { throttle: 1.0, brake: 1.0, ..Default::default() }, 9.0);
		assert!(forward(&car) < -5.0, "{}", forward(&car));
	}

	#[test]
	fn the_brake_is_twice_as_strong_rolling_forward() {
		let car = Car::default();
		assert_eq!(car.brake_torque(1.0, 1.0), [-4000.0, -12000.0]);
		assert_eq!(car.brake_torque(0.5, -1.0), [-1000.0, -3000.0]);
	}

	#[test]
	fn the_handbrake_locks_the_rear_wheels() {
		let mut car = Car { vel: [0.0, 0.0, 20.0], wheel_speed: [50.0, 50.0], ..Default::default() };
		run(&mut car, CarInput { handbrake: true, ..Default::default() }, 0.5);
		assert_eq!(car.wheel_speed[1], 0.0);
		assert!(car.wheel_speed[0] > 0.0 && forward(&car) < 17.0, "{}", forward(&car));
		run(&mut car, CarInput { handbrake: true, ..Default::default() }, 9.5);
		assert!(forward(&car).abs() < 0.01);
	}

	#[test]
	fn the_turbo_pushes_up_to_60_metres_a_second() {
		let turbo = CarInput { turbo: true, ..Default::default() };
		let mut car = Car::default();
		run(&mut car, turbo, 30.0);
		assert!(car.speed_kmh() > 190.0 && car.speed_kmh() < 217.0, "{}", car.speed_kmh());
		// Off the ground it goes on for half a second.
		let mut car = Car { airborne: true, airtime: 0.6, pos: [0.0, 1000.0, 0.0], ..Default::default() };
		run(&mut car, turbo, 0.1);
		assert_eq!(forward(&car), 0.0);
	}

	#[test]
	fn tyre_friction_grows_with_slip() {
		let t = [45.0, 10.0, 2.0, 6.0];
		assert_eq!(Car::tyre_friction(&t, 0.0, false), 0.8);
		let c = (45.0 * 0.1 * 0.2 + 10.0 * 0.1 * 0.4f32.sin()) * 0.1 * 6.0;
		assert!((Car::tyre_friction(&t, -0.2, false) - c - 0.8).abs() < 1e-5);
		assert_eq!(Car::tyre_friction(&t, 1.5, true), 2.0);
		assert_eq!(Car::slips(0.0, 3.0, 1.0), [0.0; 2]);
		let s = Car::slips(10.0, 0.0, 1.0);
		assert!((s[0] - 0.4).abs() < 1e-6 && s[1] == 0.0);
	}

	#[test]
	fn a_wall_stops_and_rubs() {
		let mut world = plane(-500.0, 500.0, -500.0, 500.0, 0.0);
		let v = |z: f32, y: f32| MeshVertex { x: 9.0, y, z, ..Default::default() };
		let wall = Mesh {
			vertices: vec![v(-500.0, -5.0), v(500.0, -5.0), v(500.0, 30.0), v(-500.0, 30.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&wall, &[0.0; 3], &[0.0; 3], 0);
		let mut car = Car { vel: [10.0, 0.0, 20.0], ..Default::default() };
		car.step(&world, &CarInput { hold: false, ..Default::default() }, 0.01);
		assert!(car.touching_wall && car.vel[0] <= 0.0, "{:?}", car.vel);
		assert!(car.vel[2] < 20.0 - 0.6 * 9.0 && car.vel[2] > 10.0, "{:?}", car.vel);
	}

	#[test]
	fn a_wall_hit_at_one_end_turns_the_car_along_it() {
		let mut world = plane(-500.0, 500.0, -500.0, 500.0, 0.0);
		let v = |z: f32, y: f32| MeshVertex { x: 11.0, y, z, ..Default::default() };
		let wall = Mesh {
			vertices: vec![v(-500.0, -5.0), v(500.0, -5.0), v(500.0, 30.0), v(-500.0, 30.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&wall, &[0.0; 3], &[0.0; 3], 0);
		// Its nose into a wall on its right: thrown back to the left, and no longer going in.
		let (sin, cos) = 0.2f32.sin_cos();
		let mut car = Car { yaw: 0.2, vel: [sin * 20.0, 0.0, cos * 20.0], ..Default::default() };
		car.step(&world, &CarInput::default(), 0.01);
		let half = max(car.spec.wheel_front[0], car.spec.wheel_rear[0]) + 2.0;
		let nose = car.spec.wheel_front[2];
		let v = car.speed_at([(sin * nose + half) / UNITS, cos * nose / UNITS]);
		assert!(car.touching_wall && car.yaw_rate < 0.0 && v[0] < 0.05, "{} {v:?}", car.yaw_rate);
	}

	#[test]
	fn it_turns_the_way_it_steers_and_holds_the_road() {
		let mut car = Car { vel: [0.0, 0.0, 10.0], wheel_speed: [25.0, 25.0], ..Default::default() };
		run(&mut car, CarInput { steer: 0.3, throttle: 0.2, ..Default::default() }, 1.0);
		assert!(car.steer > 0.19 && car.steer < 0.21);
		assert!(car.yaw > 0.3 && car.pos[0] > 0.0, "yaw {}", car.yaw);
		let across = car.vel[0] * car.yaw.cos() - car.vel[2] * car.yaw.sin();
		assert!(across.abs() < forward(&car) * 0.2, "{across}");
		// Left alone, standing, it stays put.
		let mut car = Car::default();
		run(&mut car, CarInput { steer: 1.0, ..Default::default() }, 2.0);
		assert_eq!((car.pos[0], car.pos[2], car.yaw), (0.0, 0.0, 0.0));
	}

	/// A countach's box and dynamics (VDYNS 5) on a flat road.
	fn sprung_car() -> Car {
		let mut car = Car::default();
		car.spec.hull = Some(([-10.4, 2.0, -19.9], [10.4, 11.6, 22.0]));
		car.spec.mass_centre = [0.0, -11.0, -1.5];
		car.spec.spring = [22000.0, 15000.0];
		car.spec.damping = [3000.0; 2];
		car.spec.stabiliser = [5000.0; 2];
		car.spec.wheel_front = [8.39, 0.0, 12.36];
		car.spec.wheel_rear = [8.91, 0.0, -13.23];
		car
	}

	#[test]
	fn the_tyres_turn_it_about_its_mass_centre() {
		for ahead in [-4.0, 0.0, 2.0] {
			let mut car = sprung_car();
			car.spec.mass_centre[2] = ahead;
			run(&mut car, CarInput::default(), 2.0);
			// Standing, neither axle's load turns it over the other.
			let [front, rear] = car.axle_loads().unwrap().map(|n| n - 2.0 * WHEEL_MASS * GRAVITY);
			// The axles are over the mass centre, so its pitch moves them.
			let (c, s) = (car.chassis().unwrap(), car.suspension.unwrap());
			let [a, b] = [c.at[0][1], c.at[2][1]].map(|z| s.turned([0.0, c.lever, z])[2].abs());
			assert!((front * a - rear * b).abs() < 0.02 * front * a, "{ahead}: {front} {a} {rear} {b}");
			// Turning on the spot moves its middle, not its mass centre.
			let before = car.mass_point();
			(car.yaw_rate, car.airborne) = (2.0, true);
			car.vel = [0.0; 3];
			let world = plane(-500.0, 500.0, -500.0, 500.0, 0.0);
			car.step(&world, &CarInput::default(), 0.01);
			let after = car.mass_point();
			assert!((before[0] - after[0]).abs() < 0.01 && (before[1] - after[1]).abs() < 0.01);
		}
	}

	#[test]
	fn the_body_rests_on_its_springs() {
		let mut car = sprung_car();
		let c = car.chassis().unwrap();
		let rest = car.rest(&c);
		run(&mut car, CarInput::default(), 2.0);
		let s = car.suspension.unwrap();
		assert!((s.heave - rest.heave).abs() < 0.01 && (s.pitch() - rest.pitch()).abs() < 0.005, "{s:?} {rest:?}");
		assert!(s.roll().abs() < 1e-4);
		// The springs carry the body and its extra gravity; with the wheels, the whole car.
		let n = car.axle_loads().unwrap();
		assert!((n[0] + n[1] - (600.0 * 2.5 + 600.0) * GRAVITY).abs() < 100.0, "{n:?}");
	}

	#[test]
	fn the_brakes_turn_the_body_nose_down_and_keep_at_it() {
		let mut car = sprung_car();
		car.vel = [0.0, 0.0, 20.0];
		car.wheel_speed = [50.0; 2];
		run(&mut car, CarInput { brake: 1.0, ..Default::default() }, 0.2);
		let braking = car.brake_torque(1.0, 20.0);
		let felt = car.counter_torque;
		assert!(felt < 0.0 && (felt - 0.1 * (braking[0] + braking[1])).abs() < 1.0, "{felt}");
		run(&mut car, CarInput { throttle: 1.0, ..Default::default() }, 0.2);
		assert_eq!(car.counter_torque, felt);
	}

	#[test]
	fn the_body_stays_level_in_a_bend_and_settles_after_a_drop() {
		let mut car = sprung_car();
		car.vel = [0.0, 0.0, 15.0];
		car.wheel_speed = [37.5; 2];
		run(&mut car, CarInput { steer: 0.3, throttle: 0.3, ..Default::default() }, 1.0);
		// The mass centre is at the tyres' feet: next to nothing leans it.
		let s = car.suspension.unwrap();
		assert!(s.roll().abs() < 0.02, "{s:?}");

		let mut car = sprung_car();
		let rest = car.rest(&car.chassis().unwrap());
		car.pos[1] = 30.0;
		car.airborne = true;
		run(&mut car, CarInput::default(), 0.3);
		// In the air the springs open: only the extra gravity's share holds them.
		assert!(car.suspension.unwrap().heave > rest.heave + 0.05);
		run(&mut car, CarInput::default(), 4.0);
		let s = car.suspension.unwrap();
		assert!((s.heave - rest.heave).abs() < 0.01 && s.heave_speed.abs() < 0.05, "{s:?}");
	}

	/// The same with its box to lie on.
	fn boxed_car() -> Car {
		let mut car = sprung_car();
		let (lo, hi) = car.spec.hull.unwrap();
		car.spec.corners = (0..8).map(|i| [0, 1, 2].map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] })).collect();
		car
	}

	/// The energy of the body's tilting and rising, J.
	fn tipping(car: &Car) -> f32 {
		let (c, s) = (car.chassis().unwrap(), car.suspension.unwrap());
		0.5 * (c.inertia[0] * s.pitch_rate.powi(2)
			+ c.inertia[1] * s.roll_rate.powi(2)
			+ car.spec.mass * s.heave_speed.powi(2))
	}

	#[test]
	fn a_hard_knock_lifts_its_wheels_and_it_comes_back_down() {
		let mut car = boxed_car();
		run(&mut car, CarInput::default(), 1.0);
		let rest = car.suspension.unwrap();
		car.suspension.as_mut().unwrap().roll_rate = 3.0;
		let (mut most, mut lifted) = (0.0f32, false);
		for _ in 0..40 {
			run(&mut car, CarInput::default(), 0.01);
			most = most.max(car.suspension.unwrap().roll());
			let f = car.spring_forces(&car.chassis().unwrap(), &car.suspension.unwrap(), 0.0);
			lifted |= f[0] <= -WHEEL_MASS * GRAVITY && f[2] <= -WHEEL_MASS * GRAVITY;
		}
		assert!(lifted && most > 0.1 && most < 1.5, "{most}");
		run(&mut car, CarInput::default(), 5.0);
		let s = car.suspension.unwrap();
		assert!((s.roll() - rest.roll()).abs() < 0.02 && (s.heave - rest.heave).abs() < 0.02, "{s:?}");
	}

	/// Its mass centre is under its floor: from its side it turns back onto its wheels. Flat
	/// on its roof it stays.
	#[test]
	fn it_rights_itself_from_its_side_but_not_its_roof() {
		for roll in [1.5, -1.5, 2.0, -2.0, 2.9, -2.9] {
			let mut car = boxed_car();
			run(&mut car, CarInput::default(), 0.1);
			let rest = car.rest(&car.chassis().unwrap());
			car.suspension = Some(Suspension::tipped(2.0, 0.0, roll));
			let mut most = 0.0f32;
			for _ in 0..1200 {
				run(&mut car, CarInput::default(), 0.01);
				most = most.max(tipping(&car));
			}
			let s = car.suspension.unwrap();
			if f32::abs(roll) > 2.5 {
				assert!(car.upright() < -0.99 && s.roll_rate.abs() < 0.05, "{roll}: {s:?}");
			} else {
				assert!(s.roll().abs() < 0.02 && (s.heave - rest.heave).abs() < 0.02, "{roll}: {s:?}");
			}
			// No more than it fell with.
			assert!(most < car.spec.mass * 2.5 * GRAVITY * 2.2, "{roll}: {most}");
		}
	}

	/// On its side it slides to a stop, and its engine drives nothing.
	#[test]
	fn a_tipped_car_rubs_along_the_road() {
		let mut car = boxed_car();
		run(&mut car, CarInput::default(), 0.1);
		car.suspension = Some(Suspension::tipped(1.0, 0.0, 1.57));
		car.vel = [0.0, 0.0, 15.0];
		run(&mut car, CarInput { throttle: 1.0, ..Default::default() }, 0.3);
		assert!(forward(&car) < 14.5, "{}", forward(&car));
	}

	#[test]
	fn it_turns_right_over_any_way() {
		let near = |a: f32, b: f32| (a - b).abs() < 0.002;
		for (pitch, roll) in [(0.3, 0.0), (0.0, 0.7), (-0.4, 2.5), (1.2, -1.0)] {
			let s = Suspension::tipped(0.0, pitch, roll);
			assert!(near(s.pitch(), pitch) && near(s.roll(), roll), "{s:?}");
		}
		// Up comes from the nose's rate, down on the right from the roll's.
		let mut s = Suspension { pitch_rate: 1.0, ..Default::default() };
		assert_eq!(s.turn_on(0.1), 0.0);
		assert!((s.pitch() - 0.1).abs() < 0.002);
		s = Suspension { roll_rate: 1.0, ..Default::default() };
		s.turn_on(0.1);
		assert!((s.roll() - 0.1).abs() < 0.002);
		// End over end, past standing on its tail, the car faces the other way halfway and
		// its first way again after the whole turn.
		let (mut s, mut yaw) = (Suspension { pitch_rate: 2.0 * PI, ..Default::default() }, 0.0);
		for i in 0..1000 {
			yaw += s.turn_on(0.001);
			if i == 500 {
				assert!(s.upright() < -0.99);
			}
		}
		assert!(s.upright() > 0.999 && turn_between(0.0, yaw).abs() < 0.01, "{yaw} {s:?}");
		// Tilting one way, then another, and back leaves it facing a little aside: the car
		// takes that over, and the body as a whole stays where it was.
		let mut s = Suspension::tipped(0.0, 0.8, 0.0);
		(s.pitch_rate, s.roll_rate) = (0.5, 2.0);
		let (mut plain, was) = (s.turn, s);
		let yaw = s.turn_on(0.1);
		plain = turn_after([-0.025, 0.0, -0.1, 1.0], plain);
		let whole = Suspension { turn: plain, ..was }.turned([0.0, 0.0, 1.0]);
		let [x, y, z] = s.turned([0.0, 0.0, 1.0]);
		let (sin, cos) = yaw.sin_cos();
		assert!(yaw.abs() > 0.001);
		assert!(near(x * cos + z * sin, whole[0]) && near(y, whole[1]) && near(z * cos - x * sin, whole[2]));
	}

	/// A box of a traffic car, dm wide, high and long.
	fn traffic(size: [f32; 3], mass: f32) -> Car {
		let (lo, hi) = ([-size[0] / 2.0, 0.0, -size[2] / 2.0], [size[0] / 2.0, size[1], size[2] / 2.0]);
		let corners = (0..8).map(|i| [0, 1, 2].map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] })).collect();
		let mut car = Car::default();
		car.spec.knock_mass = mass;
		car.make_traffic((lo, hi), corners, Some([size[1] / 2.0; 4]));
		car
	}

	fn skid(car: &mut Car, seconds: f32) -> f32 {
		let world = plane(-5000.0, 5000.0, -5000.0, 5000.0, 0.0);
		let mut least = 1.0f32;
		for _ in 0..(seconds * 100.0) as i32 {
			car.slide(0.0, 0.0, false, 0.01);
			car.step(&world, &CarInput::default(), 0.01);
			least = least.min(car.upright());
		}
		least
	}

	#[test]
	fn traffic_lies_flat_and_skids_level() {
		let mut car = traffic([18.0, 14.0, 42.0], 1000.0);
		assert!(skid(&mut car, 2.0) > 0.9999);
		let s = car.suspension.unwrap();
		assert!(s.heave.abs() < 0.005 && s.pitch().abs() < 0.005, "{s:?}");
		// Its middle is lower than it is half wide over the road's friction: it only slides.
		car.vel = [12.0, 0.0, 0.0];
		assert!(skid(&mut car, 3.0) > 0.95);
		assert!(car.vel[0].abs() < 0.1 && car.upright() > 0.999);
	}

	/// Driven along, pressed down as it goes (VEH_01, VEH_02 and VEH_12).
	#[test]
	fn traffic_cruises_and_changes_lane_level() {
		for (size, mass) in [([23.0, 32.0, 78.0], 6000.0), ([16.0, 13.4, 33.8], 600.0), ([27.4, 35.4, 68.6], 900.0)] {
			let mut car = traffic(size, mass);
			car.vel = [0.0, 0.0, 18.0];
			let world = plane(-50000.0, 50000.0, -50000.0, 50000.0, 0.0);
			for i in 0..1500 {
				let push = (18.0 - forward(&car)).clamp(0.0, 0.5);
				let side = if i % 400 < 40 { 0.02 } else { 0.0 };
				// The driver runs once a frame, at 66 of them a second.
				car.slide(push, side, i % 3 != 0, 0.01);
				car.step(&world, &CarInput::default(), 0.01);
				assert!(car.upright() > 0.99, "{i}: {:?}", car.suspension);
			}
			assert!(forward(&car) > 5.0);
		}
	}

	/// Off the ground the road can't tip it, however fast it goes.
	#[test]
	fn traffic_thrown_up_stays_level() {
		let mut car = traffic([16.0, 13.4, 33.8], 600.0);
		skid(&mut car, 0.5);
		car.vel = [0.0, 0.0, 18.0];
		car.suspension.as_mut().unwrap().heave_speed = 4.0;
		let world = plane(-5000.0, 5000.0, -5000.0, 5000.0, 0.0);
		let mut left = None;
		for _ in 0..40 {
			car.slide(0.0, 0.0, true, 0.01);
			car.step(&world, &CarInput::default(), 0.01);
			let s = car.suspension.unwrap();
			if s.heave > 0.05 {
				// It keeps the turn it left the road with.
				let rate = *left.get_or_insert(s.pitch_rate);
				assert!((s.pitch_rate - rate).abs() < 0.03, "{rate}: {s:?}");
			}
		}
		assert!(left.is_some());
	}

	/// Up a kerb of 7.5 cm at 63 km/h (stage 4).
	#[test]
	fn a_kerb_does_not_launch_traffic() {
		let mut world = plane(-5000.0, 5000.0, -5000.0, 0.0, 0.0);
		let v = |x: f32, z: f32| MeshVertex { x, y: 0.75, z, ..Default::default() };
		let kerb = Mesh {
			vertices: vec![v(-5000.0, 0.0), v(5000.0, 0.0), v(5000.0, 5000.0), v(-5000.0, 5000.0)],
			indices: vec![0, 1, 2, 0, 2, 3],
			..Default::default()
		};
		world.add_mesh(&kerb, &[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0], 0);
		let mut car = traffic([16.0, 13.4, 33.8], 600.0);
		car.pos = [0.0, 0.0, -100.0];
		car.vel = [0.0, 0.0, 17.5];
		for i in 0..300 {
			let push = (17.5 - forward(&car)).clamp(0.0, 0.5);
			car.slide(push, 0.0, i % 3 != 0, 0.01);
			car.step(&world, &CarInput::default(), 0.01);
			let s = car.suspension.unwrap();
			assert!(s.upright() > 0.98 && s.heave < 0.2, "{i}: {s:?}");
		}
		assert!(car.pos[1] > 0.7 && car.pos[2] > 100.0, "{:?}", car.pos);
	}

	#[test]
	fn a_tall_truck_skidding_sideways_topples() {
		let mut truck = traffic([24.0, 36.0, 90.0], 6000.0);
		skid(&mut truck, 0.5);
		truck.vel = [14.0, 0.0, 0.0];
		assert!(skid(&mut truck, 6.0) < 0.2);
		// The way it went, onto its right side; there it stays.
		let s = truck.suspension.unwrap();
		assert!(s.roll() > 1.0 && truck.upright() < 0.2, "{s:?}");
		assert!(truck.vel[0].abs() < 0.2, "{:?}", truck.vel);
		// Straight on it brakes level.
		let mut truck = traffic([24.0, 36.0, 90.0], 6000.0);
		truck.vel = [0.0, 0.0, 14.0];
		assert!(skid(&mut truck, 4.0) > 0.98);
	}
}
