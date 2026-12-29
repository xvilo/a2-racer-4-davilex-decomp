//! A computer driver (ai_carc.cpp, ai_racer.cpp, ai_path.cpp, ai_cops.cpp, ai_nwtrf.cpp in
//! the original): follows the lanes of the stage's drive map, picking the lane that is free
//! of slower cars, holding its speed to the angle of the lane six nodes on, and backing out
//! when it is stuck. Nothing steers round objects (FUN_0041a1a0: the lane's node, the push
//! aside, FUN_00403c70).
//!
//! Speeds are the original's internal ones, which are m/s (its debug output and
//! ai_supercop.cpp multiply them by 3.6 for km/h); most ini speeds are read as a quarter
//! of the number written there (Gm_ini.cpp).

use std::rc::Rc;

use crate::game::car::{Car, CarInput};
use crate::game::police::CopAction;
use crate::game::track::{DriveNode, Track};
use crate::xvga::inifile::atoi;

#[allow(clippy::approx_constant)]
const PI: f32 = 3.14159265;

/// C's remainderf: x - n * y, n being x / y rounded to the nearest integer (ties to even).
fn remainderf(x: f32, y: f32) -> f32 {
	let (x, y) = (x as f64, y as f64);
	(x - (x / y).round_ties_even() * y) as f32
}

/// Another car, as the drivers see it: the drive map node it is nearest to (the original
/// keeps a list of cars on each node, rd_drmap.cpp), where it is and how fast it goes.
#[derive(Clone, Copy, Debug, Default)]
pub struct AiCar {
	pub node: i32,
	pub pos: [f32; 3],
	/// forward, m/s
	pub speed: f32,
	pub traffic: bool,
	/// The player, sounding the horn.
	pub horn: bool,
	/// Traffic waiting at a red light.
	pub halting: bool,
}

/// Which lanes a driver prefers (FUN_00418710): straight on, or those to one side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaneDir {
	#[default]
	Straight,
	Left,
	Right,
}

impl LaneDir {
	/// A cop beside its target prefers the lanes away from it (FUN_004081e0).
	pub fn away(self) -> LaneDir {
		match self {
			LaneDir::Straight => LaneDir::Straight,
			LaneDir::Left => LaneDir::Right,
			LaneDir::Right => LaneDir::Left,
		}
	}
}

/// intel.ini [STEERING BEHAVIOR] (FUN_00403a70): no steering under MinAngle, all of it
/// over MaxAngle, angle / SteerFactor percent between; angles are 4096 to a turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SteerLaw {
	pub min: f32,
	pub max: f32,
	pub factor: f32,
}

/// behavior.ini, what the supercop's driving uses of it (ai_behavior.cpp): speeds in m/s
/// (the ini's km/h), the fields it scales by 0.01 as fractions.
#[derive(Clone, Copy, Debug, Default)]
pub struct SupercopLaw {
	pub max_corner_speed: f32,
	pub patrol_speed: f32,
	pub acceleration: f32,
	pub aggression: f32,
	pub risk: f32,
	pub handbrake_bias: f32,
	/// percent
	pub overtake_bash: i32,
	/// percent, MegaphoneFrequency
	pub megaphone: i32,
	/// units
	pub stay_in_lane: f32,
	/// The chances of the three attacks, STATE 0x26, 0x27 and 0x28.
	pub biases: [u32; 3],
}

/// The supercop's states (FUN_0041e910).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hunt {
	/// 0x1d, FUN_0041f070
	#[default]
	Patrol,
	/// 0x1e, FUN_0041f350
	Chase,
	/// 0x26, FUN_004200e0: gets ahead, then brakes across the target's way.
	Cut,
	/// 0x27, FUN_00420740: comes alongside, then steers into it.
	Block,
	/// 0x28, FUN_00420ca0: stays behind, then rams it on the turbo.
	Rear,
	/// 0x29, FUN_004210e0: a swipe from beside.
	Swipe,
	/// 0x23, FUN_0041f9f0: its own car is a wreck. There is no way out of it.
	KnockedOut,
	/// 0x21, FUN_0041fca0: the target dawdles; backs off and charges it.
	Charge,
	/// 0x24, FUN_0041fbd0: on its side or its roof; waits until it is back on its wheels.
	RolledOver,
}

#[derive(Clone, Debug, Default)]
pub struct HuntMind {
	pub state: Hunt,
	/// How long it has been in it ([5ce9f4]).
	age: f32,
	previous: Hunt,
	entered: bool,
	/// The attack picked as it began the chase (FUN_00421d80).
	attack: Hunt,
	/// The step within the state ([5cec3c]) and what Charge does after stopping.
	step: i32,
	after: i32,
	timer: f32,
	/// How long its target has been under 40 km/h near it (FUN_004215d0).
	dawdling: f32,
	steer: f32,
	aim: [f32; 2],
	/// The attack is over ([5cec60]); one came to its point ([5cec78]).
	done: bool,
	struck: bool,
	/// The turbo, which stays as the last state to touch it left it ([5ceadd]).
	turbo: bool,
	/// A radio call to make.
	pub say: Option<&'static str>,
	/// The megaphone has been decided on in this attack ([5cec2c]), and is to sound now.
	megaphoned: bool,
	pub megaphone: bool,
	/// To be put back on the road.
	pub lost: bool,
}

/// What the communicator hears as the supercop enters a state. after_strike: it has hit
/// its target, which is not ahead of it.
fn said_entering(state: Hunt, previous: Hunt, after_strike: bool) -> Option<&'static str> {
	match state {
		// FUN_0041f070 (0x41f160): back from any of the four attacks.
		Hunt::Patrol => (matches!(previous, Hunt::Cut | Hunt::Block | Hunt::Rear | Hunt::Swipe) && after_strike)
			.then_some("~police_outsmarted"),
		// FUN_0041f350 (0x41f425): as it takes up the chase from its patrol.
		Hunt::Chase => (previous == Hunt::Patrol).then_some("~warning_from_harry"),
		// FUN_004200e0, FUN_00420740, FUN_00420ca0; the swipe (FUN_004210e0) says nothing.
		Hunt::Cut | Hunt::Block | Hunt::Rear => Some("~attack"),
		Hunt::Swipe | Hunt::Charge | Hunt::RolledOver | Hunt::KnockedOut => None,
	}
}

impl HuntMind {
	fn enter(&mut self, to: Hunt) {
		if self.state == to {
			return;
		}
		self.previous = self.state;
		self.state = to;
		self.age = 0.0;
		self.entered = true;
	}
}

/// Traffic only: traffic.ini flags and what it is doing (ai_nwtrf.cpp).
#[derive(Clone, Debug, Default)]
pub struct TrafficMind {
	pub flags: u32,
	/// The speed of the zone it is in, m/s (FUN_00413de0).
	pub zone_speed: f32,
	/// Past a chunk with trigger 44 it stays where it is (FUN_00415640, state 2).
	pub parked: bool,
	/// At the stop line with the lights red: it slows by three times its speed a second
	/// (FUN_00414c00); race.rs applies it.
	pub halting: bool,
	/// What its actuator adds each physics step, m/s: forward, and at its rear end to the
	/// right (FUN_00428950). None at a red light and where the lane ends.
	pub push: [f32; 2],
	/// The driver ran this step (not so at the red light or parked).
	pub steered: bool,
	/// It is following a path off the road (FUN_00414640).
	pub leaving: bool,
	/// Making way for the player's horn: the side it keeps to (0 left, 2 right) from then on
	/// (states 7 and 8).
	pub yielding: Option<i32>,
	/// Leaving along a path (FUN_004150e0): the points, the next one, and the path's index.
	pub exit: Option<(Rc<Vec<[f32; 3]>>, usize, usize)>,
	pub gone: bool,
}

/// traffic.ini's words (FUN_00413a10).
pub mod traffic_flag {
	pub const TOO_SLOW: u32 = 4;
	pub const TOO_FAST: u32 = 8;
	pub const SPEED_FREAK: u32 = 0x10;
	pub const GRANNY: u32 = 0x20;
	pub const SLOPPY: u32 = 0x40;
	pub const BLIND: u32 = 0x80;
	pub const RED_LIGHT: u32 = 0x800;

	pub fn named(word: &str) -> u32 {
		match word {
			"TOO_SLOW" => TOO_SLOW,
			"TOO_FAST" => TOO_FAST,
			"SPEED_FREAK" => SPEED_FREAK,
			"GRANNY" => GRANNY,
			"SLOPPY" => SLOPPY,
			"BLIND" => BLIND,
			"LEFT" => 0x100,
			"RIGHT" => 0x200,
			"DRUNK" => 0x400,
			"RED_LIGHT" => RED_LIGHT,
			"VLUCHTSTROOK" => 0x1000,
			_ => 0,
		}
	}
}

/// FUN_00413de0: a traffic car's speed (m/s) in the zone a trigger (4, 5, 6, 8) starts;
/// l: the limits of the zones 4, 5 and 6 in m/s.
pub fn traffic_zone_speed(trigger: i32, flags: u32, l: [f32; 3]) -> f32 {
	use traffic_flag::*;
	let slow = flags & TOO_SLOW != 0;
	let fast = flags & TOO_FAST != 0;
	let freak = flags & SPEED_FREAK != 0;
	match trigger {
		4 if slow => l[0] - 5.0,
		4 if fast => l[0] + 5.0,
		4 if freak => l[2],
		4 => l[0],
		5 if slow => l[1] - 10.0,
		5 if fast => l[1] + 10.0,
		6 if slow => l[2] - 15.0,
		6 if fast => l[2] + 15.0,
		6 if freak => l[2] + 35.0,
		6 => l[2],
		_ if slow => l[0] - 5.0,
		_ if fast => l[1],
		_ if freak => l[2] + 20.0,
		_ => l[1],
	}
}

/// opponent.ini's words for a racer on a stage (FUN_004198b0, FUN_004199f0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opponent {
	/// see AiDriver::corner
	pub corner: f32,
	pub irritating: bool,
	pub aggressive: bool,
	pub pushing: bool,
	/// The place (0 first) it wants to be in through each tenth of the race; -1 any.
	pub target_pos: [i32; 10],
}

impl Opponent {
	pub fn parse(words: &[String]) -> Opponent {
		let has = |w: &str| words.iter().any(|x| x == w);
		// FUN_00403440: NOVICE 1/15, NORMAL 1/17, all else 1/19.
		let corner = if has("NOVICE") {
			1.0 / 15.0
		} else if has("NORMAL") {
			1.0 / 17.0
		} else {
			1.0 / 19.0
		};
		let mut target_pos = [-1; 10];
		if let Some(at) = words.iter().position(|w| w == "TARGETPOS") {
			for (i, p) in target_pos.iter_mut().enumerate() {
				*p = words.get(at + 1 + i).map_or(0, |v| atoi(v)) - 1;
			}
		}
		Opponent {
			corner,
			irritating: has("IRRITATING"),
			aggressive: has("AGGRESSIVE"),
			pushing: has("PUSHING"),
			target_pos,
		}
	}
}

/// FUN_0041a300: a racer's mode from the place it wants (0 first) and has: 1 ahead at all
/// cost (the turbo), 2 no faster than the car behind it, 0 neither. gap: chunks to the
/// next car behind; last: it has none.
pub fn place_mode(mode: i32, want: i32, place: i32, last: bool, gap: i32) -> i32 {
	if want != -1 {
		if want < place {
			return 1;
		}
		if place < want {
			return 2;
		}
		if mode == 1 && (last || gap.abs() < 5) {
			return 1;
		}
	}
	0
}

/// intel.ini's catch-up numbers, in m/s and chunks.
#[derive(Clone, Copy, Debug)]
pub struct CatchUp {
	pub speed: f32,
	pub close: [f32; 2],
	pub far: [f32; 2],
	pub close_chunks: [i32; 2],
	pub far_chunks: i32,
}

impl CatchUp {
	/// FUN_00403490: the most a racer may drive. ahead: chunks it is ahead of the player;
	/// follower: if it is placed before the player, the racer placed behind it: its speed,
	/// the chunks between them, and the most there may be (opponent.ini DISTANCE).
	pub fn cap(&self, league: i32, player: f32, ahead: i32, follower: Option<(f32, i32, i32)>) -> f32 {
		if (0..2).contains(&league) && player > self.speed {
			let l = league as usize;
			if ahead > self.far_chunks {
				return (player - self.far[l]).max(10.0);
			}
			if ahead > self.close_chunks[l] {
				return (player - self.close[l]).max(10.0);
			}
		}
		if let Some((speed, gap, most)) = follower
			&& speed >= 20.0
			&& gap > most
		{
			return speed - 5.0;
		}
		f32::INFINITY
	}
}

/// FUN_00407d20: a - b on a road of n chunks, the short way round.
pub fn chunk_diff(a: i32, b: i32, n: i32) -> i32 {
	if n <= 0 {
		return 0;
	}
	let d = (a - b).rem_euclid(n);
	if d > n / 2 { d - n } else { d }
}

/// FUN_00403ea0: the angle from where a car faces to a point, 4096 to a turn, to the
/// right positive (-2048..2048).
pub fn angle_to(car: &Car, x: f32, z: f32) -> f32 {
	let want = (x - car.pos[0]).atan2(z - car.pos[2]);
	remainderf(want - car.yaw, 2.0 * PI) * 4096.0 / (2.0 * PI)
}

fn forward_speed(car: &Car) -> f32 {
	car.vel[0] * car.yaw.sin() + car.vel[2] * car.yaw.cos()
}

#[derive(Clone)]
pub struct AiDriver {
	/// Corner-speed coefficient (ai_carc.cpp FUN_00403440): its limit is 60 m/s less this
	/// times the angle to the lane ahead.
	pub corner: f32,
	/// Speed cap in m/s (catch-up; the car behind it).
	pub cap: f32,
	/// Traffic only: it drives against the race's way.
	pub against: bool,
	/// the drive map node it is nearest to
	pub node: i32,
	/// Time since it last came into another chunk (FUN_00417ea0); over 2 s it breaks free.
	pub stuck: f32,
	chunk: i32,
	/// STATE_BREAK_FREE, and the time spent slow or going back in it.
	breaking: bool,
	slow: f32,
	free_steer: f32,
	rnd: u32,
	/// The throttle and brake as they build up (FUN_004037a0).
	throttle: f32,
	brake: f32,
	/// Its lane preference, and FUN_0041a300's mode: 1 uses the turbo.
	pub lane: LaneDir,
	pub mode: i32,
	/// Pushing the car on this side (FUN_0041a090), for so long.
	pub push: Option<(LaneDir, f32)>,
	/// The picture's frame time: the police brake by it (FUN_00407ed0).
	pub frame: f32,
	/// Which drive map nodes' lanes run the race's way: it keeps to those (against: to the
	/// others).
	pub race_lanes: Option<Rc<Vec<bool>>>,
	/// Traffic only: true while the traffic lights are red or orange.
	pub red_light: Option<bool>,
	/// All the cars about, and which of them it is.
	pub others: Option<Rc<Vec<AiCar>>>,
	pub me: usize,
	pub steer_law: Option<SteerLaw>,
	pub hunt: HuntMind,
	/// The supercop: the node its target is at.
	pub target_node: i32,
	pub traffic: TrafficMind,
	/// A path's police car: the points it drives along, the next one, and its speed.
	pub path: Option<(Rc<Vec<[f32; 3]>>, usize, f32)>,
	/// The handbrake is on, for its tactic's HANDBRAKE or to let its target catch up.
	handbrake: bool,
	turning: bool,
	turn_steer: f32,
}

impl Default for AiDriver {
	fn default() -> Self {
		AiDriver {
			corner: 1.0 / 19.0,
			cap: f32::INFINITY,
			against: false,
			node: -1,
			stuck: 0.0,
			chunk: -1,
			breaking: false,
			slow: 0.0,
			free_steer: 0.0,
			rnd: 1,
			throttle: 0.0,
			brake: 0.0,
			lane: LaneDir::Straight,
			mode: 0,
			push: None,
			frame: 1.0 / 60.0,
			race_lanes: None,
			red_light: None,
			others: None,
			me: usize::MAX,
			steer_law: None,
			hunt: HuntMind::default(),
			target_node: -1,
			traffic: TrafficMind::default(),
			path: None,
			handbrake: false,
			turning: false,
			turn_steer: 0.0,
		}
	}
}

/// What the cars on a node leave of a lane (FUN_00418280's records).
#[derive(Clone, Copy)]
struct Lane {
	open: bool,
	slowest: f32,
	node: i32,
}

/// How the police keep to their target.
#[derive(Clone, Copy, PartialEq)]
enum Pace {
	/// FUN_00407ed0
	CatchUp,
	/// FUN_00407d90
	Level,
	/// FUN_00408030
	Ahead,
}

impl AiDriver {
	/// Picks the lane node nearest to the car that runs its way.
	pub fn find_lane(&mut self, track: &Track, car: &Car) {
		let fx = car.yaw.sin();
		let fz = car.yaw.cos();
		let mut best = 1e30f32;
		self.node = -1;
		for (i, n) in track.drive.iter().enumerate() {
			if n.next < 0 || n.next >= track.drive.len() as i32 {
				continue;
			}
			let nx = &track.drive[n.next as usize].pos;
			if let Some(lanes) = &self.race_lanes
				&& i < lanes.len()
			{
				if lanes[i] == self.against {
					continue;
				}
			} else if (nx[0] - n.pos[0]) * fx + (nx[2] - n.pos[2]) * fz <= 0.0 {
				continue;
			}
			let dx = n.pos[0] - car.pos[0];
			let dz = n.pos[2] - car.pos[2];
			// Prefer nodes ahead of the car.
			let d = dx * dx + dz * dz + if dx * fx + dz * fz < 0.0 { 4000.0 } else { 0.0 };
			if d < best {
				best = d;
				self.node = i as i32;
			}
		}
	}

	fn allowed(&self, i: i32) -> bool {
		match &self.race_lanes {
			Some(lanes) if i >= 0 && (i as usize) < lanes.len() => lanes[i as usize] != self.against,
			_ => true,
		}
	}

	/// FUN_004aac20: the nearest of the nodes of its side of the chunk it is in (the stage's
	/// own lists, etappe<n>.pmp); FUN_00418050: not one with trigger 2 if the chunk has
	/// another.
	pub fn locate(&mut self, track: &Track, car: &Car) {
		let dn = &track.drive;
		let here = usize::try_from(car.chunk)
			.ok()
			.and_then(|c| track.road.chunks.get(c))
			.map_or(&[][..], |c| &c.links[if self.against { 1 } else { 2 }]);
		let dist = |i: i32| {
			let p = &dn[i as usize].pos;
			(p[0] - car.pos[0]).powi(2) + (p[1] - car.pos[1]).powi(2) + (p[2] - car.pos[2]).powi(2)
		};
		let nearest = here
			.iter()
			.copied()
			.filter(|&i| i >= 0 && (i as usize) < dn.len())
			.min_by(|&a, &b| dist(a).total_cmp(&dist(b)));
		match nearest {
			Some(i) => self.node = i,
			None => self.find_lane(track, car),
		}
		if self.node >= 0 && dn[self.node as usize].trigger == 2 {
			if let Some(&i) = here.iter().find(|&&i| dn.get(i as usize).is_some_and(|d| d.trigger != 2)) {
				self.node = i;
			}
		}
	}

	/// FUN_004188c0: the node so many on, by whatever link there is.
	fn on_by(&self, dn: &[DriveNode], from: i32, count: i32) -> i32 {
		let mut at = from;
		for _ in 0..count {
			let Some(to) = [1, 0, 2].into_iter().map(|w| link(dn, at, w)).find(|&i| i >= 0) else {
				break;
			};
			at = to;
		}
		at
	}

	/// The other cars on a node.
	fn cars_on(&self, node: i32) -> impl Iterator<Item = &AiCar> {
		let me = self.me;
		self.others
			.iter()
			.flat_map(|v| v.iter().enumerate())
			.filter(move |(i, c)| *i != me && c.node == node)
			.map(|(_, c)| c)
	}

	/// FUN_00422c00: the speed of the slowest car on a node that is ahead of it.
	fn slowest_on(&self, car: &Car, node: i32) -> f32 {
		let f = [car.yaw.sin(), car.yaw.cos()];
		self.cars_on(node)
			.filter(|c| (c.pos[0] - car.pos[0]) * f[0] + (c.pos[2] - car.pos[2]) * f[1] > 0.0)
			.fold(f32::MAX, |a, c| a.min(c.speed))
	}

	/// FUN_00418890: the node two on, in the lane it takes: of those with no slower car on
	/// them the one it prefers, else the fastest.
	pub fn choose_lane(&self, track: &Track, car: &Car) -> i32 {
		let dn = &track.drive;
		let at = self.node;
		let mine = forward_speed(car);
		let mut l = [Lane { open: true, slowest: f32::MAX, node: -1 }; 5];
		// FUN_00418100: the cars beside it on its own node.
		for c in self.cars_on(at) {
			let a = angle_to(car, c.pos[0], c.pos[2]);
			if a.abs() < 512.0 {
				if c.speed < mine {
					l[2].open = false;
				}
			} else if a > 384.0 && a < 1536.0 {
				l[3].open = false;
				l[4].open = false;
			} else if a < -384.0 && a > -1536.0 {
				l[0].open = false;
				l[1].open = false;
			}
		}
		// FUN_00418280: the lanes: 0 and 1 to the left, 2 straight on, 3 and 4 to the right.
		for (side, near, far) in [(0, 1, 0), (2, 3, 4)] {
			let b = link(dn, at, side);
			if b < 0 {
				l[near].open = false;
				l[far].open = false;
				continue;
			}
			let v = self.slowest_on(car, b);
			l[near].slowest = v;
			l[far].slowest = v;
			for (k, way) in [(near, 1), (far, side)] {
				let c = link(dn, b, way);
				if c < 0 {
					l[k].open = false;
				} else {
					l[k].node = c;
					l[k].slowest = l[k].slowest.min(self.slowest_on(car, c));
				}
			}
		}
		let b = link(dn, at, 1);
		if b < 0 {
			l[2].open = false;
		} else {
			l[2].slowest = self.slowest_on(car, b);
			let c = link(dn, b, 1);
			if c < 0 {
				l[2].open = false;
			} else {
				l[2].node = c;
				l[2].slowest = l[2].slowest.min(self.slowest_on(car, c));
			}
			for (k, side) in [(1, 0), (3, 2)] {
				let c = link(dn, b, side);
				if !l[k].open && c >= 0 {
					l[k] = Lane { open: true, slowest: l[k].slowest.min(self.slowest_on(car, c)), node: c };
				}
			}
		}
		// FUN_00423560: traffic on it counts, ahead or not.
		for k in &mut l {
			if k.node >= 0 {
				k.slowest = self.cars_on(k.node).filter(|c| c.traffic).fold(k.slowest, |a, c| a.min(c.speed));
			}
		}
		pick_lane(dn, &mut l, mine, self.lane).unwrap_or_else(|| self.on_by(dn, at, 2))
	}

	/// Whether a node is the one beside its own, on either side.
	pub fn beside(&self, track: &Track, node: i32) -> bool {
		node >= 0 && [6, 7].into_iter().any(|w| link(&track.drive, self.node, w) == node)
	}

	/// The lane another car is in, seen from its own (FUN_004235f0).
	pub fn lane_towards(&self, track: &Track, car: &Car, other: &Car) -> LaneDir {
		let dn = &track.drive;
		if self.node < 0 || self.node >= dn.len() as i32 {
			return LaneDir::Straight;
		}
		let here = &dn[self.node as usize];
		let on = self.on_by(dn, self.node, 1);
		let p = &dn[on as usize].pos;
		let (mut fx, mut fz) = (p[0] - here.pos[0], p[2] - here.pos[2]);
		let len = (fx * fx + fz * fz).sqrt();
		if len < 1e-3 {
			return LaneDir::Straight;
		}
		fx /= len;
		fz /= len;
		let across = |x: f32, z: f32| x * fz - z * fx;
		// Half a lane's width, by the lane beside this one.
		let half = [6, 7]
			.into_iter()
			.map(|w| link(dn, self.node, w))
			.filter(|&i| i >= 0)
			.map(|i| {
				let q = &dn[i as usize].pos;
				across(q[0] - here.pos[0], q[2] - here.pos[2]).abs() / 2.0
			})
			.fold(f32::INFINITY, f32::min);
		let off = across(other.pos[0] - car.pos[0], other.pos[2] - car.pos[2]);
		if off > half {
			LaneDir::Right
		} else if off < -half {
			LaneDir::Left
		} else {
			LaneDir::Straight
		}
	}

	/// The angle (0..500, 4096 to a turn) to the lane six nodes on, which holds its speed
	/// down (FUN_0040ddf0).
	fn bend(&self, track: &Track, car: &Car) -> f32 {
		let p = &track.drive[self.on_by(&track.drive, self.node, 6) as usize].pos;
		angle_to(car, p[0], p[2]).abs().floor().min(500.0)
	}

	/// FUN_00403a70, with the port's own steering where intel.ini has none.
	fn steer_to(&self, car: &Car, x: f32, z: f32) -> f32 {
		let a = angle_to(car, x, z);
		match self.steer_law {
			Some(l) if a.abs() < l.min => 0.0,
			Some(l) if a.abs() > l.max => a.signum(),
			Some(l) => (a / l.factor / 100.0).clamp(-1.0, 1.0),
			None => (a * 2.0 * PI / 4096.0 * 2.5).clamp(-1.0, 1.0),
		}
	}

	/// FUN_004037a0: the throttle builds up in a second, the brake in half of one.
	fn keep_speed(&mut self, speed: f32, target: f32, dt: f32) {
		if speed < target {
			self.throttle = (self.throttle + dt).min(1.0);
			self.brake = 0.0;
		} else {
			self.brake = (self.brake + 2.0 * dt).min(1.0);
			self.throttle = 0.0;
		}
	}

	/// The police take the throttle off and add to the brake (FUN_00402ea0, FUN_00402e80):
	/// the throttle builds up again from nothing.
	fn hold_back(&mut self, inp: &mut CarInput, more: f32) {
		self.throttle = 0.0;
		self.brake = (self.brake + more).min(1.0);
		inp.throttle = 0.0;
		inp.brake = self.brake;
		inp.turbo = false;
	}

	/// The point a lane node leads to: the node itself (FUN_00407d90 and the like steer at
	/// the one choose_lane gives, two on).
	fn aim_at(track: &Track, node: i32) -> [f32; 2] {
		let p = &track.drive[node as usize].pos;
		[p[0], p[2]]
	}

	/// Steers down the lane it chooses, at its corner speed; false if there is no lane.
	fn follow(&mut self, track: &Track, car: &Car, dt: f32, inp: &mut CarInput) -> bool {
		self.locate(track, car);
		if self.node < 0 {
			return false;
		}
		let dn = &track.drive;
		let to = self.choose_lane(track, car);
		let mut aim = Self::aim_at(track, to);
		// FUN_0041a090: towards the lane beside, the longer the further.
		if let Some((side, time)) = &mut self.push {
			let b = link(dn, to, if *side == LaneDir::Left { 6 } else { 7 });
			if b >= 0 {
				let (p, q) = (&dn[to as usize].pos, &dn[b as usize].pos);
				aim[0] += (q[0] - p[0]) * *time * 0.4;
				aim[1] += (q[2] - p[2]) * *time * 0.4;
			}
			*time += dt;
		}
		inp.steer = self.steer_to(car, aim[0], aim[1]);
		let x = self.bend(track, car);
		let target = (60.0 - x * self.corner).min(self.cap);
		self.keep_speed(forward_speed(car), target, dt);
		inp.throttle = self.throttle;
		inp.brake = self.brake;
		inp.turbo = self.mode == 1 && x < 50.0;
		true
	}

	/// STATE_BREAK_FREE (FUN_00404c90, FUN_00419e80, FUN_00404eb0): over two seconds in the
	/// same chunk it backs out, the wheels turned a little at random, till it has been
	/// slow or going back for two and a half.
	fn break_free(&mut self, car: &Car, dt: f32, may: bool, after: f32, inp: &mut CarInput) -> bool {
		if car.chunk != self.chunk {
			self.chunk = car.chunk;
			if self.stuck >= 0.0 {
				self.stuck = 0.0;
			}
		}
		if !self.breaking {
			self.stuck += dt;
			if self.stuck <= after {
				return false;
			}
			if !may {
				self.stuck = 0.0;
				return false;
			}
			self.breaking = true;
			self.rnd = self.rnd.wrapping_mul(1103515245).wrapping_add(12345 + self.me as u32);
			self.free_steer = (20 - ((self.rnd >> 16) % 40) as i32) as f32 / 100.0;
			self.throttle = 0.0;
			self.slow = 0.0;
			self.stuck = -3.0;
		}
		self.brake = (self.brake + dt).min(1.0);
		if forward_speed(car) < 2.0 {
			self.slow += dt;
		}
		if self.slow > 2.5 {
			self.breaking = false;
			self.brake = 0.0;
			self.throttle = 1.0;
			self.stuck = -5.0;
		}
		*inp = CarInput { steer: self.free_steer, throttle: self.throttle, brake: self.brake, ..Default::default() };
		true
	}

	/// What a racer does this step.
	pub fn drive(&mut self, track: &Track, car: &Car, dt: f32) -> CarInput {
		let mut inp = CarInput::default();
		if !self.break_free(car, dt, true, 2.0, &mut inp) {
			self.follow(track, car, dt, &mut inp);
		}
		inp
	}

	/// STATE_ACT_LIKE_TRAFFIC (FUN_00408e10): a cop that gave up, at most 16 m/s.
	pub fn act_like_traffic(&mut self, track: &Track, car: &Car, dt: f32) -> CarInput {
		let mut inp = CarInput::default();
		self.lane = LaneDir::Straight;
		self.push = None;
		self.handbrake = false;
		self.turning = false;
		self.follow(track, car, dt, &mut inp);
		if forward_speed(car) > 16.0 {
			self.hold_back(&mut inp, 2.0 * self.frame);
		}
		inp
	}

	/// STATE_FOLLOW_PATH (FUN_00413520): from point to point at the path's speed; true at
	/// the end.
	pub fn follow_path(&mut self, car: &Car, dt: f32) -> (CarInput, bool) {
		let mut inp = CarInput::default();
		let Some((points, at, speed)) = &mut self.path else {
			return (inp, true);
		};
		let Some(p) = points.get(*at).copied() else {
			return (inp, true);
		};
		let (dx, dz) = (p[0] - car.pos[0], p[2] - car.pos[2]);
		if dx * dx + dz * dz < 30.0 * 30.0 {
			*at += 1;
		}
		let speed = *speed;
		self.keep_speed(forward_speed(car), speed, dt);
		inp.steer = self.steer_to(car, p[0], p[2]);
		inp.throttle = self.throttle;
		inp.brake = self.brake;
		(inp, false)
	}

	/// A traffic car's step (FUN_00414910, FUN_00414320, FUN_00415640). The car is moved
	/// by traffic.push; the returned pedals only tell which the driver picked.
	pub fn drive_traffic(&mut self, track: &Track, car: &Car) -> CarInput {
		let mut inp = CarInput::default();
		let speed = forward_speed(car);
		// FUN_00415860: at a red light till that changes, wherever it rolls to.
		self.traffic.halting &= self.red_light == Some(true);
		self.traffic.steered = false;
		self.traffic.leaving = false;
		// A push lasts one physics step: 4a5d9c normalises the actuator's stored one in
		// place, which leaves an impulse of 1. With no node to go to (a lane closed to
		// traffic, flag 4) the car rolls to a stop.
		self.traffic.push = [0.0; 2];
		if self.traffic.parked || self.traffic.halting {
			return inp;
		}
		if let Some((points, at, _)) = &mut self.traffic.exit {
			let Some(p) = points.get(*at).copied() else {
				self.traffic.gone = true;
				return inp;
			};
			let (dx, dz) = (p[0] - car.pos[0], p[2] - car.pos[2]);
			if dx * dx + dz * dz < 30.0 * 30.0 {
				*at += 1;
			}
			// FUN_00414640, then FUN_004150e0 keeps it between 5 m/s and the town's limit
			// (race.rs).
			let angle = Self::traffic_angle(car, p[0], p[2]);
			let target = (10.0 - angle.abs() * 0.36).max(5.0);
			self.traffic.leaving = true;
			self.traffic_pedals(&mut inp, angle, speed < target);
			return inp;
		}
		self.locate(track, car);
		if self.node < 0 {
			return inp;
		}
		let dn = &track.drive;
		let flags = self.traffic.flags;
		if self.traffic.yielding.is_none()
			&& dn[self.node as usize].trigger == 10
			&& self.red_light == Some(true)
			&& flags & traffic_flag::RED_LIGHT == 0
		{
			self.traffic.halting = true;
			return inp;
		}
		self.make_way(dn);
		if let Some(to) = self.traffic_node(dn, car) {
			// FUN_00414470: straight at the node, by the angle to it; FUN_00414320.
			let p = &dn[to as usize].pos;
			let angle = Self::traffic_angle(car, p[0], p[2]);
			let target = self
				.traffic
				.zone_speed
				.min((30.0 - angle.abs() * 0.18).max(5.0))
				.min(self.slowest_on(car, to))
				.min(self.slowest_on(car, self.node));
			self.traffic_pedals(&mut inp, angle, speed < target);
		}
		inp
	}

	/// The angle to a point as the traffic sees it (FUN_00414470): the arcsine of how far it
	/// is to the side, 4096 to a turn, to the right positive (-1024..1024).
	fn traffic_angle(car: &Car, x: f32, z: f32) -> f32 {
		let side = (angle_to(car, x, z) * 2.0 * PI / 4096.0).sin();
		side.clamp(-1.0, 1.0).asin() * 4096.0 / (2.0 * PI)
	}

	/// FUN_00428950: 0.8 m/s forward a step or 0.25 back, and the rear end pushed to the
	/// side by the angle (steer = -2/3 of it, FUN_00414450; times 1/300 and 0.1).
	fn traffic_pedals(&mut self, inp: &mut CarInput, angle: f32, go: bool) {
		self.traffic.push = [if go { 0.8 } else { -0.25 }, -angle * 0.6666667 * 0.0033333334 * 0.1];
		self.traffic.steered = true;
		inp.throttle = if go { 1.0 } else { 0.0 };
		inp.brake = if go { 0.0 } else { 1.0 };
		inp.steer = angle / 1024.0;
	}

	/// The player behind it sounding the horn: into the lane to its left if that is free,
	/// else to its right (FUN_00423040, FUN_004155b0). It stays so till it is hooted at again
	/// (0x415b00), and minds no lights, exits or signs meanwhile.
	fn make_way(&mut self, dn: &[DriveNode]) {
		let flags = self.traffic.flags;
		let back = if self.traffic.yielding.is_some() {
			5
		} else if flags & traffic_flag::GRANNY != 0 {
			10
		} else if flags & traffic_flag::BLIND != 0 {
			3
		} else {
			5
		};
		let mut i = self.node;
		for _ in 0..back {
			if i < 0 {
				return;
			}
			if self.cars_on(i).any(|c| c.horn) {
				self.traffic.yielding = [0, 2].into_iter().find(|&side| {
					let b = link(dn, self.node, side);
					b >= 0 && self.free(dn, b, 2)
				});
				return;
			}
			i = link(dn, i, 3);
		}
	}

	/// FUN_00422f20: a lane it may move into: no car just behind that node. It means to look
	/// `back` nodes back, but looks at the same one each time.
	fn free(&self, dn: &[DriveNode], node: i32, back: i32) -> bool {
		if dn[node as usize].flags & 4 != 0 {
			return false;
		}
		let behind = link(dn, node, 3);
		back == 0 || behind < 0 || self.cars_on(behind).next().is_none()
	}

	/// FUN_00414140: the node two on: straight on if that is open, else to the left, else
	/// to the right.
	fn traffic_node(&self, dn: &[DriveNode], car: &Car) -> Option<i32> {
		// FUN_004140b0
		let order = match self.traffic.yielding {
			Some(0) => [0, 1, 2],
			Some(_) => [2, 1, 0],
			None => [1, 0, 2],
		};
		let flags = self.traffic.flags;
		let back = if flags & traffic_flag::GRANNY != 0 {
			3
		} else if flags & traffic_flag::SLOPPY != 0 {
			1
		} else if flags & traffic_flag::BLIND != 0 {
			0
		} else {
			2
		};
		let mine = forward_speed(car);
		// FUN_00414140: two lane changes ahead, trying each way and backing up from a dead end.
		let open = |from: i32| {
			order.into_iter().filter_map(move |w| {
				let i = link(dn, from, w);
				if i < 0 {
					return None;
				}
				let open = if w == 1 {
					// FUN_00422d90
					dn[i as usize].flags & 4 == 0
						&& !self.cars_on(i).any(|c| {
							let a = angle_to(car, c.pos[0], c.pos[2]).rem_euclid(4096.0);
							a > 512.0 && a < 3072.0 && c.speed < mine && !c.halting
						})
				} else {
					self.free(dn, i, back)
				};
				open.then_some(i)
			})
		};
		open(self.node).find_map(|first| open(first).next())
	}

	/// A cop after its target, doing its tactic's action (FUN_00408cb0); true if it is in
	/// place for it, so that the action's time runs.
	pub fn cop(&mut self, track: &Track, car: &Car, target: &Car, dt: f32, action: CopAction) -> (CarInput, bool) {
		let mut inp = CarInput::default();
		let theirs = forward_speed(target);
		if self.break_free(car, dt, theirs > 20.0, 2.0, &mut inp) {
			return (inp, false);
		}
		self.locate(track, car);
		let n = track.road.chunks.len() as i32;
		let d = chunk_diff(car.chunk, target.chunk, n);
		// STATE_HANDBRAKE_TURN (FUN_004053a0, FUN_004191c0): over three chunks ahead it
		// slides till its target is near again.
		if d > 3 && action != CopAction::ROAD_BLOCK {
			if !self.turning {
				self.turning = true;
				self.turn_steer = 0.0;
			}
			self.turn_steer = (self.turn_steer + 0.75 * dt).min(1.0);
			inp.steer = self.turn_steer;
			inp.handbrake = true;
			return (inp, false);
		}
		self.turning = false;
		if action != CopAction::HANDBRAKE {
			self.handbrake = false;
		}
		let towards = self.lane_towards(track, car, target);
		let a = angle_to(car, target.pos[0], target.pos[2]).abs();
		let beside = a > 768.0 && a < 1280.0;
		let not_ahead = if d > 0 { Pace::Ahead } else { Pace::CatchUp };
		if action != CopAction::PUSHING {
			self.push = None;
		}
		let (pace, lane, done) = match action {
			CopAction::BESIDE if d == 0 && beside => (Pace::Level, towards.away(), true),
			CopAction::BESIDE => (not_ahead, LaneDir::Straight, false),
			CopAction::SIGN => (Pace::Level, towards, true),
			CopAction::INTO if d == 0 && a > 512.0 && a < 1536.0 => (Pace::Level, towards, true),
			CopAction::INTO => (if d >= 0 { Pace::Ahead } else { Pace::CatchUp }, LaneDir::Straight, false),
			CopAction::MEGAPHONE | CopAction::STATUS => (Pace::Level, LaneDir::Straight, true),
			CopAction::FRONT if d == 1 => (Pace::Level, towards, true),
			CopAction::FRONT if d < 1 => (Pace::CatchUp, LaneDir::Straight, false),
			CopAction::FRONT => (Pace::Ahead, towards, false),
			CopAction::HANDBRAKE => {
				if self.handbrake || (towards == LaneDir::Straight && d == 2) {
					self.handbrake = true;
					inp.handbrake = true;
					inp.steer = -1.0;
					return (inp, true);
				}
				(if d == 2 { Pace::Level } else { Pace::Ahead }, towards, false)
			}
			// FUN_004089f0 is empty: it does nothing.
			CopAction::ROAD_BLOCK => return (inp, false),
			CopAction::PUSHING if d.abs() < 2 && beside => {
				// FUN_0041a090: only a racer in STATE_PUSHING_LEFT leans left; a cop leans
				// right whichever side its target is on.
				if self.push.is_none() {
					self.push = Some((LaneDir::Right, 0.0));
				}
				(Pace::Level, towards.away(), true)
			}
			CopAction::PUSHING => {
				self.push = None;
				(not_ahead, LaneDir::Straight, false)
			}
		};
		self.lane = lane;
		self.follow(track, car, dt, &mut inp);
		let most = match pace {
			Pace::CatchUp if action == CopAction::HANDBRAKE => f32::INFINITY,
			Pace::CatchUp => theirs + (5.0 - 3.0 * d as f32).max(0.0),
			Pace::Level => theirs,
			Pace::Ahead => theirs - 5.0,
		};
		if forward_speed(car) > most {
			self.hold_back(&mut inp, 4.0 * self.frame);
		}
		(inp, done)
	}

	/// Its dice start elsewhere each race.
	pub fn seed(&mut self, luck: u32) {
		self.rnd ^= luck;
	}

	fn roll(&mut self, n: u32) -> u32 {
		self.rnd = self.rnd.wrapping_mul(1103515245).wrapping_add(12345 + self.me as u32);
		(self.rnd >> 16) % n
	}

	/// Steers for the lane node two on.
	fn steer_down_lane(&mut self, track: &Track, car: &Car) -> f32 {
		let to = self.choose_lane(track, car);
		self.hunt.aim = Self::aim_at(track, to);
		self.steer_to(car, self.hunt.aim[0], self.hunt.aim[1])
	}

	/// Whether it is getting itself unstuck.
	pub fn breaks_free(&self) -> bool {
		self.breaking
	}

	/// The supercop's car is a wreck (FUN_0041f9f0).
	pub fn knock_out(&mut self) {
		self.breaking = false;
		self.hunt.turbo = false;
		self.hunt.enter(Hunt::KnockedOut);
	}

	/// The supercop: its state changes (FUN_0041e910) and what each does.
	pub fn supercop(&mut self, track: &Track, car: &Car, target: &Car, dt: f32, law: &SupercopLaw) -> CarInput {
		let mut inp = CarInput::default();
		if self.hunt.state == Hunt::KnockedOut {
			inp.handbrake = true;
			return inp;
		}
		// FUN_004214c0, asked in these states and while it breaks free (FUN_0041e910).
		let rolled = car.upright() <= 0.2;
		let asked = matches!(self.hunt.state, Hunt::Patrol | Hunt::Chase | Hunt::Charge) || self.breaking;
		if rolled && asked && self.hunt.state != Hunt::RolledOver {
			self.breaking = false;
			self.hunt.turbo = false;
			self.hunt.enter(Hunt::RolledOver);
			self.hunt.timer = 1.0;
		}
		if self.hunt.state == Hunt::RolledOver {
			(self.throttle, self.brake) = (0.0, 0.0);
			self.hunt.timer -= dt;
			// FUN_00421710: put back once 9 chunks behind its target or 5 ahead of it.
			let d = chunk_diff(target.chunk, car.chunk, track.road.chunks.len() as i32);
			self.hunt.lost = self.hunt.timer <= 0.0 && !(-4..9).contains(&d);
			if !rolled || self.hunt.lost {
				self.hunt.enter(Hunt::Patrol);
			}
			return inp;
		}
		// 0x421370: from any state, after five seconds in it; then back to its patrol.
		self.hunt.age += dt;
		let after = if self.hunt.age > 5.0 { 5.0 } else { f32::INFINITY };
		if self.break_free(car, dt, true, after, &mut inp) {
			if !self.breaking {
				self.hunt.enter(Hunt::Patrol);
			}
			return inp;
		}
		self.locate(track, car);
		if self.node < 0 {
			return inp;
		}
		// The original counts per picture: the share of one that this step is.
		let frame = if self.frame > 0.0 { self.frame } else { dt };
		let per = dt / frame;
		// FUN_004218b0
		let n = track.road.chunks.len() as i32;
		let d = chunk_diff(target.chunk, car.chunk, n);
		let fwd = [target.yaw.sin(), target.yaw.cos()];
		let along = (car.pos[0] - target.pos[0]) * fwd[0] + (car.pos[2] - target.pos[2]) * fwd[1];
		let ahead = d < 0 || (d < 1 && along >= 0.0);
		let speed = forward_speed(car);
		let theirs = forward_speed(target);
		// Which side of the target it is on, right positive (FUN_004218b0, [5ceb44]).
		let side = if angle_to(target, car.pos[0], car.pos[2]) > 0.0 { 1.0 } else { -1.0 };
		let towards = self.lane_towards(track, car, target);
		let cut_in = d == 0 && towards != LaneDir::Straight && theirs >= 16.0;
		let x = self.bend(track, car);
		let to_aim = |m: &HuntMind| (m.aim[0] - car.pos[0]).hypot(m.aim[1] - car.pos[2]);

		// The changes of state.
		// FUN_004215d0 is asked after the changes above it in the table, and its clock
		// starts over whenever it finds the target not dawdling.
		let sooner = match self.hunt.state {
			Hunt::Patrol => !ahead && d.abs() < 8,
			Hunt::Chase => d.abs() > 10,
			Hunt::Cut | Hunt::Block | Hunt::Rear => self.hunt.done || d.abs() > 10,
			Hunt::Swipe | Hunt::Charge | Hunt::RolledOver | Hunt::KnockedOut => true,
		};
		if !sooner {
			let dawdles = d.abs() <= 6 && theirs.abs() * 3.6 < 40.0;
			self.hunt.dawdling = if dawdles { self.hunt.dawdling + dt } else { 0.0 };
		}
		let charge = !sooner && self.hunt.dawdling >= 3.0;
		match self.hunt.state {
			Hunt::Patrol if !ahead && d.abs() < 8 => {
				self.hunt.attack = {
					let [a, b, c] = law.biases;
					let r = self.roll((a + b + c).max(1));
					if r < a {
						Hunt::Cut
					} else if r < a + b {
						Hunt::Block
					} else {
						Hunt::Rear
					}
				};
				self.hunt.enter(Hunt::Chase);
			}
			Hunt::Chase if d.abs() > 10 => self.hunt.enter(Hunt::Patrol),
			Hunt::Cut | Hunt::Block | Hunt::Rear if self.hunt.done || d.abs() > 10 => self.hunt.enter(Hunt::Patrol),
			Hunt::Patrol | Hunt::Chase | Hunt::Cut | Hunt::Block | Hunt::Rear if charge => {
				self.hunt.enter(Hunt::Charge)
			}
			Hunt::Patrol | Hunt::Chase if cut_in => self.hunt.enter(Hunt::Swipe),
			Hunt::Swipe if self.hunt.done => self.hunt.enter(self.hunt.previous),
			Hunt::Charge if theirs.abs() * 3.6 > 40.0 => self.hunt.enter(self.hunt.previous),
			_ => {}
		}

		let entered = std::mem::take(&mut self.hunt.entered);
		if entered {
			self.hunt.done = false;
			if let Some(say) = said_entering(self.hunt.state, self.hunt.previous, !ahead && self.hunt.struck) {
				self.hunt.say = Some(say);
				// Forgotten only once it has been told (0x41f15a).
				if self.hunt.state == Hunt::Patrol {
					self.hunt.struck = false;
				}
			}
			match self.hunt.state {
				Hunt::Patrol | Hunt::Chase => {}
				Hunt::Cut => self.hunt.step = 4,
				Hunt::Block => {
					self.hunt.step = 0xb;
					self.hunt.megaphoned = false;
					self.throttle = 1.0;
					self.brake = 0.0;
				}
				Hunt::Rear => self.hunt.step = 9,
				Hunt::Swipe => {
					self.hunt.step = 0x12;
					let force = (law.aggression * 100.0 + self.roll(41) as f32 - 20.0) * 0.01;
					self.hunt.steer = -force * side;
				}
				Hunt::Charge => {
					self.hunt.step = 3;
					self.hunt.timer = (self.roll(3) + 2) as f32;
					self.throttle = 0.0;
					self.brake = 0.0;
					self.hunt.turbo = false;
				}
				Hunt::RolledOver | Hunt::KnockedOut => {}
			}
		}
		self.hunt.timer -= dt;

		// FUN_00405c80, FUN_00405e90: level with the target along its way.
		let chase = |me: &mut AiDriver| {
			me.throttle = if d < 3 { (-along * (law.acceleration * 16.0 + 4.0) / 100.0).clamp(0.0, 1.0) } else { 1.0 };
			me.brake = 0.0;
		};
		let drop_back = |me: &mut AiDriver| {
			me.throttle = 0.0;
			me.brake = if d >= -2 && speed > 0.0 {
				(along * (law.acceleration * 2.42 + 0.08) / 100.0).clamp(0.0, 1.0)
			} else {
				0.0
			};
		};
		// FUN_00406220: throttle up or down to stay `keep` units along from the target.
		let hold_at = |me: &mut AiDriver, keep: f32| {
			let way = if along < keep { per } else { -per };
			me.throttle = (me.throttle + way).clamp(0.0, 1.0);
			me.brake = 0.0;
		};
		let strong = (law.aggression * 700.0 + 100.0) * frame * 0.01;

		let mut steer = 0.0;
		let mut handbrake = false;
		let mut corners = true;
		match self.hunt.state {
			Hunt::Patrol => {
				steer = self.steer_down_lane(track, car);
				if ahead {
					let way = law.acceleration * 0.01 * per;
					let way = if speed < law.patrol_speed { way } else { -way };
					self.throttle = (self.throttle + way).clamp(0.0, 1.0);
					self.brake = 0.0;
				} else {
					chase(self);
					// 0x41f2a0, and 0x41f570 in the chase: on the turbo wherever it is straight.
					self.hunt.turbo = x < 50.0;
				}
			}
			Hunt::Chase => {
				steer = self.steer_down_lane(track, car);
				if ahead {
					drop_back(self);
				} else {
					chase(self);
					self.hunt.turbo = x < 50.0;
				}
				if d < 3 {
					let attack = self.hunt.attack;
					self.hunt.enter(attack);
				}
			}
			Hunt::Cut => {
				if matches!(self.hunt.step, 4 | 5 | 6 | 8) {
					steer = self.steer_down_lane(track, car);
				}
				match self.hunt.step {
					4 => {
						chase(self);
						if d < 0 {
							self.hunt.step = 5;
							self.hunt.timer = (2 + self.roll(3)) as f32;
						}
						if cut_in && (self.roll(100) as i32) < law.overtake_bash {
							self.hunt.enter(Hunt::Swipe);
						}
					}
					5 => {
						self.lane = towards;
						hold_at(self, law.stay_in_lane);
						if !ahead {
							self.hunt.step = 4;
						}
						if self.hunt.timer <= 0.0 || (towards == LaneDir::Straight && d > -3 && speed > 30.0) {
							self.hunt.timer = 3.0;
							// The bias is read as a fraction but compared with a percentage.
							self.hunt.step = if (self.roll(100) as f32) < law.handbrake_bias { 6 } else { 7 };
						}
					}
					6 | 7 => {
						if self.hunt.step == 6 {
							self.lane = towards;
							self.throttle = 0.0;
							self.brake = strong.min(1.0);
						} else {
							self.throttle = 1.0;
							self.brake = 0.0;
							// Away from the target: the tail swings across its way.
							steer = if side > 0.0 { 1.0 } else { -1.0 };
							handbrake = true;
						}
						if self.hunt.timer <= 0.0 || !ahead || to_aim(&self.hunt) < 40.0 {
							handbrake = false;
							// Not after the handbrake turn (0x420632).
							self.hunt.struck |= self.hunt.step == 6;
							self.hunt.timer = (3 + self.roll(3)) as f32;
							self.hunt.step = 8;
						}
					}
					_ => {
						// The brake stays as it was (0x42065f).
						self.throttle = 1.0;
						if self.hunt.timer <= 0.0 || !ahead {
							self.hunt.done = true;
						}
					}
				}
			}
			Hunt::Block => {
				// FUN_00405ac0: the target's lane, 0 the rightmost, of so many.
				let (at, lanes) = lane_of(&track.drive, self.target_node);
				// FUN_00421550 compares it with the lane preference (0 straight, 1 left, 2
				// right) as though that were a lane too.
				let beside = d == 0 && (self.lane as i32 - at).abs() == 1;
				// 0x420b7d: to the target's right, or its left when it has the rightmost.
				self.lane = match at {
					1.. => LaneDir::Right,
					_ if lanes > 1 => LaneDir::Left,
					_ => LaneDir::Straight,
				};
				if self.hunt.step != 0xd {
					steer = self.steer_down_lane(track, car);
				}
				match self.hunt.step {
					0xb => {
						if beside {
							self.hunt.step = 0xc;
						}
					}
					0xc => {
						// Beside the target (FUN_00421550), one chance in the attack of the
						// megaphone (0x4209af..0x4209e7: rand() % 100 < MegaphoneFrequency).
						if beside && !self.hunt.megaphoned {
							self.hunt.megaphoned = true;
							self.hunt.megaphone = (self.roll(100) as i32) < law.megaphone;
						}
						if cut_in {
							let force = (law.aggression * 100.0 + self.roll(41) as f32 - 20.0) * 0.01;
							self.hunt.steer = -force * side;
							self.hunt.step = 0xd;
							self.hunt.timer = (2 + self.roll(5)) as f32;
						}
					}
					0xd => {
						steer = self.hunt.steer;
						if d != 0 || to_aim(&self.hunt) < 40.0 {
							self.hunt.struck = true;
							self.hunt.timer = (3 + self.roll(3)) as f32;
							self.hunt.step = 0xe;
						}
					}
					_ => {
						self.throttle = 1.0;
						if self.hunt.timer <= 0.0 || !ahead {
							self.hunt.done = true;
						}
					}
				}
				if matches!(self.hunt.step, 0xb | 0xc) {
					if ahead {
						drop_back(self);
					} else {
						chase(self);
					}
				}
			}
			Hunt::Rear => {
				self.lane = towards;
				if self.hunt.step == 9 {
					hold_at(self, -law.stay_in_lane);
					if self.hunt.timer <= 0.0 && towards == LaneDir::Straight && d < 3 && speed > 30.0 {
						self.hunt.timer = 3.0;
						self.hunt.step = 10;
					}
				} else {
					self.throttle = strong.min(1.0);
					self.brake = 0.0;
					self.hunt.turbo = true;
					if self.hunt.timer <= 0.0 || ahead || to_aim(&self.hunt) < 40.0 {
						self.hunt.struck = true;
						self.hunt.done = true;
						self.hunt.turbo = false;
					}
				}
				steer = self.steer_down_lane(track, car);
			}
			Hunt::Swipe => {
				if self.hunt.step == 0x12 {
					steer = self.hunt.steer;
					if ahead {
						drop_back(self);
					} else {
						chase(self);
					}
					if d != 0 || to_aim(&self.hunt) < 40.0 {
						self.hunt.step = 0x13;
						self.hunt.timer = (3 + self.roll(3)) as f32;
					}
				} else {
					steer = self.steer_down_lane(track, car);
					self.throttle = 1.0;
					self.brake = 0.0;
					if self.hunt.timer <= 0.0 || !ahead {
						self.hunt.done = true;
					}
				}
			}
			Hunt::Charge => {
				corners = false;
				let more = (law.acceleration * 28.0 + 4.0) * 0.01 * per;
				let gap = (target.pos[0] - car.pos[0]).hypot(target.pos[2] - car.pos[2]);
				match self.hunt.step {
					// Backs off (the brake also reverses) ...
					0 if self.hunt.timer > 0.0 && gap < 300.0 => {
						self.throttle = 0.0;
						self.brake = (self.brake + more * 0.6).min(1.0);
					}
					// ... and goes at it.
					3 if self.hunt.timer > 0.0 && gap >= 40.0 => {
						steer = self.steer_to(car, target.pos[0], target.pos[2]);
						self.throttle = (self.throttle + more).min(1.0);
						self.brake = 0.0;
					}
					0 | 3 => {
						self.hunt.after = 3 - self.hunt.step;
						self.hunt.step = 1;
						self.hunt.timer = (2 + self.roll(3)) as f32;
					}
					_ => {
						// Stops.
						let back = speed <= 0.0;
						self.throttle = if back { 1.0 } else { 0.0 };
						self.brake = if back { 0.0 } else { 1.0 };
						if speed.abs() * 3.6 < 2.0 {
							(self.throttle, self.brake) = (0.0, 0.0);
							let long = if self.hunt.after == 3 { 11 } else { 2 };
							self.hunt.timer = (long + self.roll(3)) as f32;
							self.hunt.step = self.hunt.after;
						}
					}
				}
			}
			Hunt::RolledOver | Hunt::KnockedOut => {}
		}
		if corners {
			let over = supercop_brake(speed, x, law);
			if over > 0.0 {
				self.throttle = 0.0;
				self.brake = over;
			}
		}
		inp.steer = steer.clamp(-1.0, 1.0);
		inp.throttle = self.throttle;
		inp.brake = self.brake;
		inp.handbrake = handbrake;
		inp.turbo = self.hunt.turbo;
		inp
	}
}

/// FUN_00405ac0: which lane of its side of the road a node is on, 0 the rightmost, and how many
/// there are.
fn lane_of(dn: &[DriveNode], node: i32) -> (i32, i32) {
	let count = |way: i32| {
		std::iter::successors(Some(link(dn, node, way)), |&i| Some(link(dn, i, way)))
			.take(12)
			.take_while(|&i| i >= 0)
			.count() as i32
	};
	let right = count(7);
	(right, right + 1 + count(6))
}

/// FUN_004218b0, FUN_00406390: how hard the supercop brakes for the bend x (0..500).
fn supercop_brake(speed: f32, x: f32, law: &SupercopLaw) -> f32 {
	if x <= 20.0 {
		return 0.0;
	}
	let limit = (law.max_corner_speed - 8.333334) * (1.0 - x * 0.002) + 8.333334;
	if speed <= limit {
		return 0.0;
	}
	// The part of the excess its Risk allows it to keep; the brake is a percentage.
	((speed - ((speed - limit) * law.risk + limit)) / 100.0).clamp(0.0, 1.0)
}

/// FUN_00423290: a node's neighbour: 0 left, 1 next, 2 right, 3 previous, 6 and 7 the one
/// beside it on the left and right; -1 none.
fn link(dn: &[DriveNode], node: i32, way: i32) -> i32 {
	let get = |i: i32| if i >= 0 && (i as usize) < dn.len() { Some(&dn[i as usize]) } else { None };
	let Some(n) = get(node) else { return -1 };
	let to = match way {
		0 => n.left,
		1 => n.next,
		2 => n.right,
		3 => n.prev,
		_ => {
			let side = |m: &DriveNode| if way == 6 { m.left } else { m.right };
			match get(side(n)).map(|m| m.prev).filter(|&i| i >= 0) {
				Some(i) => i,
				None => get(n.prev).map_or(-1, side),
			}
		}
	};
	if get(to).is_some() { to } else { -1 }
}

/// The nodes a car on one may have come to.
fn around(dn: &[DriveNode], node: i32) -> [i32; 6] {
	[link(dn, node, 1), link(dn, node, 3), link(dn, node, 0), link(dn, node, 2), link(dn, node, 6), link(dn, node, 7)]
}

/// FUN_00418710; None: no lane at all.
fn pick_lane(dn: &[DriveNode], l: &mut [Lane; 5], mine: f32, dir: LaneDir) -> Option<i32> {
	for k in l.iter_mut() {
		if k.open && mine < k.slowest {
			let barred = k.node >= 0 && dn[k.node as usize].flags & 4 != 0;
			k.slowest = if barred { f32::MAX / 2.0 } else { f32::MAX };
		}
	}
	let order = match dir {
		LaneDir::Straight => [2, 1, 0, 3, 4],
		LaneDir::Left => [1, 2, 0, 3, 4],
		LaneDir::Right => [3, 2, 4, 0, 1],
	};
	let open = |k: &&usize| l[**k].open && l[**k].node >= 0;
	if let Some(k) = order.iter().filter(open).find(|&&k| l[k].slowest == f32::MAX) {
		return Some(l[*k].node);
	}
	let mut best = None;
	let mut most = f32::MIN_POSITIVE;
	for &k in order.iter().filter(open) {
		if l[k].slowest > most {
			most = l[k].slowest;
			best = Some(l[k].node);
		}
	}
	best
}

#[cfg(test)]
mod tests {
	#[test]
	fn the_supercop_speaks_as_it_enters_a_state() {
		use super::{Hunt, said_entering};
		assert_eq!(said_entering(Hunt::Chase, Hunt::Patrol, false), Some("~warning_from_harry"));
		assert_eq!(said_entering(Hunt::Chase, Hunt::Swipe, false), None);
		for attack in [Hunt::Cut, Hunt::Block, Hunt::Rear] {
			assert_eq!(said_entering(attack, Hunt::Chase, false), Some("~attack"));
		}
		assert_eq!(said_entering(Hunt::Swipe, Hunt::Chase, false), None);
		assert_eq!(said_entering(Hunt::Patrol, Hunt::Swipe, true), Some("~police_outsmarted"));
		assert_eq!(said_entering(Hunt::Patrol, Hunt::Chase, true), None);
		assert_eq!(said_entering(Hunt::Patrol, Hunt::Cut, false), None);
	}

	use super::*;
	use crate::engine::collision::CollisionWorld;
	use crate::engine::mesh::{Mesh, MeshVertex};
	use crate::engine::road::RoadChunk;

	/// Three straight lanes towards +z, nodes 40 apart: node = lane * n + k, lane 0 left.
	fn road(n: i32) -> Track {
		let mut t = Track::default();
		for lane in 0..3 {
			for k in 0..n {
				let at = |l: i32, k: i32| if (0..3).contains(&l) && k >= 0 && k < n { l * n + k } else { -1 };
				t.drive.push(DriveNode {
					flags: 0,
					trigger: 0,
					pos: [lane as f32 * 40.0, 0.0, k as f32 * 40.0],
					next: at(lane, k + 1),
					left: at(lane - 1, k + 1),
					right: at(lane + 1, k + 1),
					prev: at(lane, k - 1),
				});
			}
		}
		t.road.chunks = (0..n).map(|_| RoadChunk::default()).collect();
		t
	}

	fn car_at(x: f32, z: f32, speed: f32) -> Car {
		Car { pos: [x, 0.0, z], vel: [0.0, 0.0, speed], chunk: (z / 40.0) as i32, ..Default::default() }
	}

	fn words(s: &str) -> Vec<String> {
		s.split(',').map(|w| w.to_string()).collect()
	}

	/// intel.ini [STEERING BEHAVIOR] as the game ships it.
	const STEER: SteerLaw = SteerLaw { min: 0.0, max: 400.0, factor: 4.0 };

	fn driver(others: Vec<AiCar>) -> AiDriver {
		AiDriver { others: Some(Rc::new(others)), me: 0, steer_law: Some(STEER), ..Default::default() }
	}

	#[test]
	fn remainder_as_c_has_it() {
		assert_eq!(remainderf(3.0, 2.0), -1.0);
		assert_eq!(remainderf(5.0, 2.0), 1.0);
		assert_eq!(remainderf(-7.0, 2.0 * PI), -7.0 + 2.0 * PI);
		assert_eq!(remainderf(0.5, 2.0 * PI), 0.5);
	}

	#[test]
	fn opponent_words() {
		assert_eq!(Opponent::parse(&words("IRRITATING,NOVICE")).corner, 1.0 / 15.0);
		assert_eq!(Opponent::parse(&words("NORMAL")).corner, 1.0 / 17.0);
		assert_eq!(Opponent::parse(&words("SKILLED")).corner, 1.0 / 19.0);
		assert_eq!(Opponent::parse(&words("")).corner, 1.0 / 19.0);
		let o = Opponent::parse(&words("SKILLED,TARGETPOS,1,2,3,4,5,6,0,1,1,2,PUSHING"));
		assert_eq!(o.target_pos, [0, 1, 2, 3, 4, 5, -1, 0, 0, 1]);
		assert!(o.pushing && !o.irritating && !o.aggressive);
	}

	#[test]
	fn place_modes() {
		assert_eq!(place_mode(0, -1, 3, false, 0), 0);
		assert_eq!(place_mode(0, 1, 3, false, 0), 1);
		assert_eq!(place_mode(0, 3, 1, false, 0), 2);
		assert_eq!(place_mode(1, 2, 2, false, -4), 1);
		assert_eq!(place_mode(1, 2, 2, false, -5), 0);
		assert_eq!(place_mode(2, 2, 2, false, 0), 0);
	}

	#[test]
	fn catch_up_caps() {
		let c = CatchUp { speed: 17.5, close: [5.0, 1.0], far: [12.0, 9.0], close_chunks: [15, 20], far_chunks: 40 };
		assert_eq!(c.cap(0, 17.0, 50, None), f32::INFINITY);
		assert_eq!(c.cap(0, 40.0, 41, None), 28.0);
		assert_eq!(c.cap(0, 40.0, 40, None), 35.0);
		assert_eq!(c.cap(1, 40.0, 20, None), f32::INFINITY);
		assert_eq!(c.cap(0, 18.0, 41, None), 10.0);
		// The hard league only minds the racer behind.
		assert_eq!(c.cap(2, 40.0, 41, None), f32::INFINITY);
		assert_eq!(c.cap(2, 40.0, 41, Some((30.0, 9, 8))), 25.0);
		assert_eq!(c.cap(2, 40.0, 41, Some((30.0, 8, 8))), f32::INFINITY);
		assert_eq!(c.cap(2, 40.0, 41, Some((19.0, 9, 8))), f32::INFINITY);
	}

	#[test]
	fn chunks_apart() {
		assert_eq!(chunk_diff(2, 98, 100), 4);
		assert_eq!(chunk_diff(98, 2, 100), -4);
		assert_eq!(chunk_diff(50, 0, 100), 50);
	}

	#[test]
	fn traffic_speeds() {
		use traffic_flag::*;
		let l = [12.5, 17.5, 25.0];
		assert_eq!(traffic_zone_speed(4, 0, l), 12.5);
		assert_eq!(traffic_zone_speed(4, SPEED_FREAK, l), 25.0);
		assert_eq!(traffic_zone_speed(5, TOO_FAST, l), 27.5);
		assert_eq!(traffic_zone_speed(5, SPEED_FREAK, l), 45.0);
		assert_eq!(traffic_zone_speed(6, TOO_SLOW, l), 10.0);
		assert_eq!(traffic_zone_speed(8, 0, l), 17.5);
		assert_eq!(traffic_zone_speed(8, TOO_SLOW, l), 7.5);
	}

	#[test]
	fn neighbours() {
		let t = road(10);
		assert_eq!(link(&t.drive, 12, 1), 13);
		assert_eq!(link(&t.drive, 12, 0), 3);
		assert_eq!(link(&t.drive, 12, 6), 2);
		assert_eq!(link(&t.drive, 12, 7), 22);
		assert_eq!(link(&t.drive, 2, 0), -1);
		assert_eq!(link(&t.drive, 19, 1), -1);
	}

	#[test]
	fn takes_the_free_lane() {
		let t = road(20);
		let car = car_at(40.0, 200.0, 20.0);
		let ahead = AiCar { node: 26, pos: [40.0, 0.0, 240.0], speed: 5.0, ..Default::default() };
		// Free: straight on, or the side it prefers.
		let mut d = driver(vec![AiCar::default()]);
		d.locate(&t, &car);
		assert_eq!(d.node, 25);
		assert_eq!(d.choose_lane(&t, &car), 27);
		d.lane = LaneDir::Right;
		assert_eq!(d.choose_lane(&t, &car), 47);
		// A slower car ahead: past it on the left; a faster one is no matter.
		let mut d = driver(vec![AiCar::default(), ahead]);
		d.locate(&t, &car);
		assert_eq!(d.choose_lane(&t, &car), 7);
		let mut d = driver(vec![AiCar::default(), AiCar { speed: 30.0, ..ahead }]);
		d.locate(&t, &car);
		assert_eq!(d.choose_lane(&t, &car), 27);
		// All three taken: the fastest of them.
		let left = AiCar { node: 6, pos: [0.0, 0.0, 240.0], speed: 6.0, ..Default::default() };
		let right = AiCar { node: 46, pos: [80.0, 0.0, 240.0], speed: 7.0, ..Default::default() };
		let mut d = driver(vec![AiCar::default(), ahead, left, right]);
		d.locate(&t, &car);
		assert_eq!(d.choose_lane(&t, &car), 47);
	}

	#[test]
	fn corner_speed() {
		let t = road(20);
		let mut d = driver(Vec::new());
		// Straight on at 59 m/s it still accelerates, over 60 it brakes.
		let mut inp = CarInput::default();
		assert!(d.follow(&t, &car_at(40.0, 200.0, 59.0), 0.1, &mut inp));
		assert_eq!((inp.throttle, inp.brake), (0.1, 0.0));
		assert!(d.follow(&t, &car_at(40.0, 200.0, 61.0), 0.1, &mut inp));
		assert_eq!((inp.throttle, inp.brake), (0.0, 0.2));
		// Turned 45 degrees off it: 60 - 500 / 19 = 33.7.
		let mut car = car_at(40.0, 200.0, 0.0);
		car.yaw = PI / 4.0;
		car.vel = [33.0 * car.yaw.sin(), 0.0, 33.0 * car.yaw.cos()];
		assert!(d.follow(&t, &car, 0.1, &mut inp));
		assert!(inp.throttle > 0.0);
		car.vel = [34.0 * car.yaw.sin(), 0.0, 34.0 * car.yaw.cos()];
		assert!(d.follow(&t, &car, 0.1, &mut inp));
		assert!(inp.brake > 0.0);
	}

	#[test]
	fn breaks_free() {
		let t = road(20);
		let mut d = driver(Vec::new());
		let car = car_at(40.0, 200.0, 0.0);
		for _ in 0..19 {
			assert_eq!(d.drive(&t, &car, 0.1).brake, 0.0);
		}
		let mut backing = 0;
		for _ in 0..60 {
			let i = d.drive(&t, &car, 0.1);
			if i.brake > 0.0 {
				backing += 1;
				assert!(i.steer.abs() <= 0.2 && i.throttle == 0.0);
			}
		}
		assert!((24..=26).contains(&backing), "{backing}");
		// Driving on through the chunks it never does.
		let mut d = driver(Vec::new());
		for k in 0..100 {
			assert_eq!(d.drive(&t, &car_at(40.0, 200.0 + k as f32 * 4.0, 5.0), 0.1).brake, 0.0);
		}
	}

	#[test]
	fn cop_takes_its_place() {
		let t = road(100);
		let target = car_at(40.0, 1000.0, 25.0);
		let act = |x: f32, z: f32, a: CopAction| driver(Vec::new()).cop(&t, &car_at(x, z, 25.0), &target, 0.01, a);
		assert!(act(0.0, 1000.0, CopAction::BESIDE).1);
		assert!(!act(0.0, 900.0, CopAction::BESIDE).1);
		assert!(act(0.0, 1000.0, CopAction::PUSHING).1);
		assert!(act(40.0, 1040.0, CopAction::FRONT).1);
		assert!(!act(40.0, 1000.0, CopAction::FRONT).1);
		let (i, on) = act(40.0, 1080.0, CopAction::HANDBRAKE);
		assert!(on && i.handbrake && i.steer == -1.0);
		assert!(!act(0.0, 1080.0, CopAction::HANDBRAKE).1);
		// Too far ahead: it slides to a stop.
		let (i, on) = act(40.0, 1160.0, CopAction::BESIDE);
		assert!(!on && i.handbrake);
	}

	#[test]
	fn traffic_stops_and_makes_way() {
		let mut t = road(20);
		let mut d = driver(vec![AiCar::default()]);
		d.traffic.zone_speed = 12.5;
		let car = car_at(40.0, 200.0, 10.0);
		assert_eq!(d.drive_traffic(&t, &car).throttle, 1.0);
		assert_eq!(d.drive_traffic(&t, &car_at(40.0, 200.0, 13.0)).throttle, 0.0);
		// The player hooting two nodes behind: to the left.
		let player = AiCar { node: 23, pos: [40.0, 0.0, 120.0], speed: 20.0, horn: true, ..Default::default() };
		d.others = Some(Rc::new(vec![AiCar::default(), player]));
		d.drive_traffic(&t, &car);
		assert_eq!(d.traffic.yielding, Some(0));
		assert_eq!(d.traffic_node(&t.drive, &car), Some(7));
		// It keeps to that side, minding no lights, till it is hooted at with nowhere to go.
		d.others = Some(Rc::new(vec![AiCar::default()]));
		t.drive[25].trigger = 10;
		d.red_light = Some(true);
		d.drive_traffic(&t, &car);
		assert!(d.traffic.yielding == Some(0) && !d.traffic.halting);
		let beside = |node: i32| AiCar { node, speed: 20.0, ..Default::default() };
		d.others = Some(Rc::new(vec![AiCar::default(), player, beside(5), beside(45)]));
		d.red_light = None;
		d.drive_traffic(&t, &car);
		assert_eq!(d.traffic.yielding, None);
		d.others = Some(Rc::new(vec![AiCar::default()]));
		// The stop line.
		t.drive[25].trigger = 10;
		d.red_light = Some(true);
		d.drive_traffic(&t, &car);
		assert!(d.traffic.halting);
		// Past the line it still waits, till the light changes.
		d.drive_traffic(&t, &car_at(40.0, 280.0, 5.0));
		assert!(d.traffic.halting);
		d.red_light = Some(false);
		d.drive_traffic(&t, &car);
		assert!(!d.traffic.halting);
		// FUN_00422d90: a slower car on the node ahead shuts the lane only if it is not in
		// front (512..3072 of 4096), and not if it waits at the lights.
		let slow = AiCar { node: 26, pos: [40.0, 0.0, 160.0], ..Default::default() };
		d.others = Some(Rc::new(vec![AiCar::default(), slow]));
		assert_eq!(d.traffic_node(&t.drive, &car), Some(7));
		d.others = Some(Rc::new(vec![AiCar::default(), AiCar { halting: true, ..slow }]));
		assert_eq!(d.traffic_node(&t.drive, &car), Some(27));
		d.red_light = Some(true);
		d.traffic.flags = traffic_flag::RED_LIGHT;
		d.drive_traffic(&t, &car);
		assert!(!d.traffic.halting);
	}

	#[test]
	fn a_rolled_over_supercop_waits_for_its_wheels() {
		let ring = Ring::new();
		let law = SupercopLaw::default();
		let mut ai = AiDriver::default();
		let mut car = Car { chunk: 20, ..Default::default() };
		car.spec.hull = Some(([-8.0, 0.0, -20.0], [8.0, 12.0, 20.0]));
		let mut target = Car { chunk: 22, ..Default::default() };
		let over = |roll: f32| Some(crate::game::car::Suspension::tipped(0.0, 0.0, roll));
		car.suspension = over(3.0);
		for _ in 0..200 {
			let inp = ai.supercop(&ring.track, &car, &target, 0.01, &law);
			assert_eq!((inp.throttle, inp.brake, ai.hunt.lost), (0.0, 0.0, false));
		}
		assert_eq!(ai.hunt.state, Hunt::RolledOver);
		// Its target got away: back on the road.
		target.chunk = 29;
		ai.supercop(&ring.track, &car, &target, 0.01, &law);
		assert!(ai.hunt.lost && ai.hunt.state == Hunt::Patrol);
		// Back on its wheels by itself.
		target.chunk = 22;
		ai.supercop(&ring.track, &car, &target, 0.01, &law);
		assert_eq!(ai.hunt.state, Hunt::RolledOver);
		car.suspension = over(1.3);
		ai.supercop(&ring.track, &car, &target, 0.01, &law);
		assert_eq!(ai.hunt.state, Hunt::Patrol);
	}

	#[test]
	fn lanes_count_from_the_right() {
		let t = road(10);
		assert_eq!(lane_of(&t.drive, 25), (0, 3));
		assert_eq!(lane_of(&t.drive, 15), (1, 3));
		assert_eq!(lane_of(&t.drive, 5), (2, 3));
	}

	#[test]
	fn the_supercop_catches_up_on_the_turbo() {
		let ring = Ring::new();
		let law = SupercopLaw::default();
		let car = Car { chunk: 20, ..Default::default() };
		let target = Car { chunk: 40, ..Default::default() };
		let mut ai = AiDriver { chunk: 20, ..Default::default() };
		ai.locate(&ring.track, &car);
		let straight = ai.bend(&ring.track, &car) < 50.0;
		assert_eq!(ai.supercop(&ring.track, &car, &target, 0.01, &law).turbo, straight);
		// Its car a wreck, it stands there with the handbrake on for good.
		ai.knock_out();
		for _ in 0..1000 {
			let i = ai.supercop(&ring.track, &car, &target, 0.01, &law);
			assert!(i.handbrake && !i.turbo && i.throttle == 0.0 && i.brake == 0.0);
		}
		assert_eq!(ai.hunt.state, Hunt::KnockedOut);
	}

	/// 0x421370: a supercop that gets nowhere breaks free, charging or not, but only once it
	/// has been at one thing for five seconds.
	#[test]
	fn a_wedged_supercop_breaks_free() {
		let ring = Ring::new();
		let law = SupercopLaw::default();
		let car = Car { chunk: 20, ..Default::default() };
		let target = Car { chunk: 22, ..Default::default() };
		let mut ai = AiDriver { chunk: 20, ..Default::default() };
		ai.hunt.enter(Hunt::Charge);
		ai.stuck = 4.9;
		for _ in 0..490 {
			ai.supercop(&ring.track, &car, &target, 0.01, &law);
			assert!(!ai.breaking && ai.hunt.state == Hunt::Charge, "{:?}", ai.hunt);
		}
		for _ in 0..20 {
			ai.supercop(&ring.track, &car, &target, 0.01, &law);
		}
		assert!(ai.breaking);
		for _ in 0..300 {
			ai.supercop(&ring.track, &car, &target, 0.01, &law);
		}
		assert!(!ai.breaking && ai.hunt.state != Hunt::Charge, "{:?}", ai.hunt);
	}

	#[test]
	fn supercop_brakes_for_bends() {
		let mut law = SupercopLaw { max_corner_speed: 27.8, acceleration: 0.5, ..Default::default() };
		assert_eq!(supercop_brake(60.0, 20.0, &law), 0.0);
		assert_eq!(supercop_brake(8.0, 500.0, &law), 0.0);
		assert!((supercop_brake(28.333334, 500.0, &law) - 0.2).abs() < 1e-4);
		law.risk = 1.0;
		assert!(supercop_brake(28.0, 500.0, &law) < 1e-4);
	}

	/// On a flat ring road (300 m round its middle, three lanes) with the real car physics.
	struct Ring {
		track: Track,
		world: CollisionWorld,
	}

	impl Ring {
		const N: i32 = 180;

		fn new() -> Ring {
			let mut track = road(Self::N);
			for (i, d) in track.drive.iter_mut().enumerate() {
				let (lane, k) = (i as i32 / Self::N, i as i32 % Self::N);
				let wrap = |l: i32| if (0..3).contains(&l) { l * Self::N + (k + 1) % Self::N } else { -1 };
				d.pos = Self::at(k as f32, 2960.0 + 40.0 * lane as f32);
				d.next = wrap(lane);
				d.right = wrap(lane - 1);
				d.left = wrap(lane + 1);
				d.prev = lane * Self::N + (k + Self::N - 1) % Self::N;
			}
			let mut world = CollisionWorld::default();
			for (k, c) in track.road.chunks.iter_mut().enumerate() {
				c.pos = Self::at(k as f32, 3000.0);
			}
			world.build(&track.road);
			let v = |x: f32, z: f32| MeshVertex { x, z, ..Default::default() };
			let m = Mesh {
				vertices: vec![v(-9e3, -9e3), v(9e3, -9e3), v(9e3, 9e3), v(-9e3, 9e3)],
				indices: vec![0, 1, 2, 0, 2, 3],
				..Default::default()
			};
			for k in 0..Self::N {
				world.add_mesh(&m, &[0.0; 3], &[0.0; 3], k);
			}
			Ring { track, world }
		}

		/// Turning right: x = r cos, z = r sin would turn left.
		fn at(k: f32, r: f32) -> [f32; 3] {
			let a = k * 2.0 * PI / Self::N as f32;
			[-r * a.cos(), 0.0, r * a.sin()]
		}

		fn car(&self, k: f32, r: f32, speed: f32) -> Car {
			let yaw = k * 2.0 * PI / Self::N as f32;
			let vel = [yaw.sin() * speed, 0.0, yaw.cos() * speed];
			Car { pos: Self::at(k, r), yaw, vel, chunk: k as i32, ..Default::default() }
		}
	}

	#[test]
	fn holds_a_lane_round_a_ring() {
		let ring = Ring::new();
		let mut car = ring.car(0.0, 3000.0, 0.0);
		let mut d = driver(Vec::new());
		let (mut round, mut last, mut off) = (0, 0, 0.0f32);
		for _ in 0..12000 {
			let i = d.drive(&ring.track, &car, 0.01);
			car.step(&ring.world, &i, 0.01);
			round += chunk_diff(car.chunk, last, Ring::N);
			last = car.chunk;
			let r = (car.pos[0] * car.pos[0] + car.pos[2] * car.pos[2]).sqrt();
			off = off.max((r - 3000.0).abs());
		}
		assert!(round > Ring::N, "{round}");
		assert!(off < 60.0, "{off}");
	}

	/// Everybody's step, as race.rs does it: 0 the target, then the car under test.
	fn see(ring: &Ring, cars: &[Car], ai: &mut [AiDriver]) {
		for (d, c) in ai.iter_mut().zip(cars) {
			d.locate(&ring.track, c);
		}
		let about: Vec<AiCar> = (cars.iter().zip(ai.iter()).enumerate())
			.map(|(i, (c, d))| AiCar {
				node: d.node,
				pos: c.pos,
				speed: forward_speed(c),
				traffic: i == 0,
				horn: false,
				halting: false,
			})
			.collect();
		let about = Rc::new(about);
		for (i, d) in ai.iter_mut().enumerate() {
			d.others = Some(about.clone());
			d.me = i;
		}
	}

	#[test]
	fn a_fast_racer_passes_slow_traffic() {
		let ring = Ring::new();
		let mut cars = [ring.car(20.0, 3000.0, 8.0), ring.car(0.0, 3000.0, 20.0)];
		cars[1].spec.hp = 300.0;
		cars[1].spec.top_speed = 130.0;
		let mut ai = [driver(Vec::new()), driver(Vec::new())];
		ai[0].traffic.zone_speed = 8.0;
		cars[0].sliding = true;
		cars[0].hull = [8.0, 20.0];
		let (mut nearest, mut off, mut passed) = (f32::MAX, 0.0f32, false);
		for _ in 0..3000 {
			see(&ring, &cars, &mut ai);
			ai[0].drive_traffic(&ring.track, &cars[0]);
			let [drive, side] = ai[0].traffic.push;
			cars[0].slide(drive, side, true, 0.01);
			cars[0].step(&ring.world, &CarInput::default(), 0.01);
			let i = ai[1].drive(&ring.track, &cars[1], 0.01);
			cars[1].step(&ring.world, &i, 0.01);
			let gap = [cars[0].pos[0] - cars[1].pos[0], cars[0].pos[2] - cars[1].pos[2]];
			nearest = nearest.min((gap[0] * gap[0] + gap[1] * gap[1]).sqrt());
			off = off.max(((cars[1].pos[0].powi(2) + cars[1].pos[2].powi(2)).sqrt() - 3000.0).abs());
			passed |= chunk_diff(cars[1].chunk, cars[0].chunk, Ring::N) > 5;
		}
		assert!(passed);
		assert!(nearest > 20.0, "{nearest}");
		assert!(off < 80.0, "{off}");
		assert!((20.0..35.0).contains(&cars[0].speed_kmh()));
	}

	#[test]
	fn a_cop_gets_beside_its_target() {
		let ring = Ring::new();
		let mut cars = [ring.car(3.0, 3000.0, 25.0), ring.car(0.0, 2960.0, 10.0)];
		for c in &mut cars {
			c.spec.hp = 300.0;
			c.spec.top_speed = 220.0;
		}
		let mut ai = [driver(Vec::new()), driver(Vec::new())];
		ai[0].cap = 25.0;
		let mut beside = 0;
		for _ in 0..6000 {
			see(&ring, &cars, &mut ai);
			let i = ai[0].drive(&ring.track, &cars[0], 0.01);
			cars[0].step(&ring.world, &i, 0.01);
			let (i, on) = ai[1].cop(&ring.track, &cars[1], &cars[0], 0.01, CopAction::BESIDE);
			cars[1].step(&ring.world, &i, 0.01);
			beside += on as i32;
		}
		assert!(beside > 100, "{beside}");
	}
}
