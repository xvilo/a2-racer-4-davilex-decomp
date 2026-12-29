//! The race's cameras (cm_main.cpp, cam_main.cpp), the projection and how much of the road
//! is drawn (Gm_main.cpp). Positions are game units (decimetres).

const PI: f32 = 3.14159265;

/// The original moved its camera a fixed part of the way each frame; the port takes that at
/// 30 frames a second, as effects.rs does for the particles.
const FRAMES: f32 = 30.0;

/// DAT_006fb974, the field of view across in half turns: 67.5 degrees, or 108 while the
/// fast-forward pick-up lasts.
pub const FOV: f32 = 0.375;
pub const FOV_FAST: f32 = 0.6;
/// FUN_004b39d0's far plane.
pub const FAR: f32 = 12500.0;
/// game.ini [OPTIONS] visiblechunks as shipped, and the fewest it takes (FUN_0044a630).
pub const VISIBLE_CHUNKS: i32 = 25;
pub const VISIBLE_LEAST: i32 = 10;

/// FUN_004b39d0 and the viewport (FUN_004c0e10): the picture's angle from top to bottom,
/// radians, of a field of view `f` across. aspect: width / height.
pub fn vertical_fov(f: f32, aspect: f32) -> f32 {
	2.0 * ((f * PI / 2.0).tan() / aspect).atan()
}

/// FUN_004517f0: the near plane follows the field of view.
pub fn near_plane(f: f32) -> f32 {
	0.5 / f
}

/// FUN_0044df70: the first of the chunks drawn, from the camera's chunk and the cosine
/// between the view and the road there. visible: how many are.
pub fn first_chunk(chunk: i32, cos: f32, n: i32, visible: i32) -> i32 {
	let first = if cos > 0.5736 {
		chunk - 2
	} else if cos < -0.5736 {
		chunk - visible + 2
	} else {
		chunk - visible / 2
	};
	first.rem_euclid(n.max(1))
}

pub fn chunk_visible(chunk: i32, first: i32, n: i32, visible: i32) -> bool {
	(chunk - first).rem_euclid(n.max(1)) <= visible
}

fn part(rate: f32, dt: f32) -> f32 {
	1.0 - (1.0 - rate).powf(FRAMES * dt)
}

/// The car being looked at: where it is, its axes and its speed (m/s).
pub struct Subject {
	pub pos: [f32; 3],
	pub right: [f32; 3],
	pub up: [f32; 3],
	pub fwd: [f32; 3],
	pub vel: [f32; 3],
}

fn dot(a: &[f32; 3], b: &[f32; 3]) -> f32 {
	a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Subject {
	/// FUN_004b1380's position lock: only the way along and across turns with the car, the
	/// height is straight up.
	pub fn offset(&self, x: f32, y: f32, z: f32) -> [f32; 3] {
		[
			self.pos[0] + self.right[0] * x + self.fwd[0] * z,
			self.pos[1] + y,
			self.pos[2] + self.right[2] * x + self.fwd[2] * z,
		]
	}

	/// ... and its target lock: a point in the car's own frame.
	pub fn above(&self, y: f32) -> [f32; 3] {
		[self.pos[0] + self.up[0] * y, self.pos[1] + self.up[1] * y, self.pos[2] + self.up[2] * y]
	}
}

/// FUN_004b1380: a camera on a car, catching up with its place in the car's frame.
pub struct Follow {
	pub eye: [f32; 3],
	/// where behind the car (x, z in its frame); kept while it is slow
	behind: [f32; 2],
	/// the parts a frame, across and along
	rate: [f32; 2],
	/// the race view's height over the car and offset along it
	up: f32,
	back: f32,
	/// behind the way the car goes (not for view 13)
	turns: bool,
}

impl Follow {
	/// The rates the views set (0x438d00): the parts of the way a frame across, up and along.
	const RATE: [f32; 2] = [0.245, 0.7];
	/// DAT_006c357c, the part of the way up a frame; no view changes it.
	const RATE_UP: f32 = 0.1;

	/// car: the player's, CAR_CFG.INI's entry. The race's view is number car + 5
	/// (0x43c5fa), and FUN_004390d0 has its own offsets for some.
	fn view(view: i32) -> (f32, f32, bool) {
		match view {
			10 => (33.0, -33.0, true),
			12 => (40.0, -40.0, true),
			13 => (45.0, -55.0, false),
			_ => (26.0, -33.0, true),
		}
	}

	/// Changes to one of the race's views, 5 to 13.
	pub fn set_view(&mut self, view: i32) {
		(self.up, self.back, self.turns) = Self::view(view);
		if !self.turns {
			self.behind = [0.0, self.back];
		}
	}

	pub fn new(subject: &Subject, car: i32) -> Self {
		let (up, back, turns) = Self::view(car + 5);
		// DAT_00719bb8 starts as (0, 25, -80) (0x4b1340): that far behind until the car has
		// gone fast enough.
		let behind = if turns { [0.0, -80.0] } else { [0.0, back] };
		Follow { eye: Self::place(subject, behind, up), behind, rate: Self::RATE, up, back, turns }
	}

	/// FUN_004b1380: the offset turns with the car across the ground; its height is added
	/// to the car's, straight up.
	pub fn place(car: &Subject, across: [f32; 2], up: f32) -> [f32; 3] {
		let p = car.offset(across[0], 0.0, across[1]);
		[p[0], car.pos[1] + up, p[2]]
	}

	/// The race's view: behind where the car is going, not where it points.
	pub fn chase(&mut self, car: &Subject, dt: f32) {
		if self.turns {
			let vx = dot(&car.vel, &car.right);
			let vz = dot(&car.vel, &car.fwd);
			let sq = vx * vx + vz * vz;
			let v = sq.sqrt();
			if sq > 150.0 {
				self.behind = [vx / v * self.back * 2.0, vz / v * self.back * 2.0];
			}
			let rate = (v * 0.01).clamp(0.1, 0.25);
			self.rate = [rate, rate * 2.5];
		}
		let want = Self::place(car, self.behind, self.up);
		self.approach(car, &want, dt);
	}

	/// A view at a place in the car's frame: how far to its right and ahead.
	pub fn fixed(&mut self, car: &Subject, up: f32, across: [f32; 2], dt: f32) {
		self.rate = Self::RATE;
		self.approach(car, &Self::place(car, across, up), dt);
	}

	fn approach(&mut self, car: &Subject, want: &[f32; 3], dt: f32) {
		let d = [want[0] - self.eye[0], want[1] - self.eye[1], want[2] - self.eye[2]];
		let x = dot(&d, &car.right) * part(self.rate[0], dt);
		let y = dot(&d, &car.up) * part(Self::RATE_UP, dt);
		let z = dot(&d, &car.fwd) * part(self.rate[1], dt);
		for a in 0..3 {
			self.eye[a] += car.right[a] * x + car.up[a] * y + car.fwd[a] * z;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn car(vel: [f32; 3]) -> Subject {
		Subject { pos: [100.0, 10.0, 200.0], right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fwd: [0.0, 0.0, 1.0], vel }
	}

	fn near(a: f32, b: f32, by: f32) {
		assert!((a - b).abs() < by, "{a} is not {b}");
	}

	#[test]
	fn field_of_view_is_measured_across() {
		near(vertical_fov(FOV, 4.0 / 3.0).to_degrees(), 53.24, 0.05);
		near(vertical_fov(FOV_FAST, 4.0 / 3.0).to_degrees(), 91.8, 0.1);
		near(vertical_fov(FOV, 1.0).to_degrees(), 67.5, 0.01);
		near(near_plane(FOV), 1.3333, 0.001);
	}

	#[test]
	fn the_road_is_drawn_where_the_camera_looks() {
		let n = 100;
		let ahead = first_chunk(50, 1.0, n, VISIBLE_CHUNKS);
		assert!(chunk_visible(48, ahead, n, VISIBLE_CHUNKS) && chunk_visible(73, ahead, n, VISIBLE_CHUNKS));
		assert!(!chunk_visible(47, ahead, n, VISIBLE_CHUNKS) && !chunk_visible(74, ahead, n, VISIBLE_CHUNKS));
		let back = first_chunk(50, -1.0, n, VISIBLE_CHUNKS);
		assert!(chunk_visible(27, back, n, VISIBLE_CHUNKS) && chunk_visible(52, back, n, VISIBLE_CHUNKS));
		assert!(!chunk_visible(26, back, n, VISIBLE_CHUNKS) && !chunk_visible(53, back, n, VISIBLE_CHUNKS));
		let across = first_chunk(50, 0.0, n, VISIBLE_CHUNKS);
		assert!(chunk_visible(38, across, n, VISIBLE_CHUNKS) && chunk_visible(63, across, n, VISIBLE_CHUNKS));
		// around the start line
		let wrapped = first_chunk(1, 1.0, n, VISIBLE_CHUNKS);
		assert_eq!(wrapped, 99);
		assert!(
			chunk_visible(99, wrapped, n, VISIBLE_CHUNKS)
				&& chunk_visible(24, wrapped, n, VISIBLE_CHUNKS)
				&& !chunk_visible(98, wrapped, n, VISIBLE_CHUNKS)
		);
	}

	#[test]
	fn chase_settles_behind_the_way_the_car_goes() {
		// Sliding straight to the right.
		let c = car([20.0, 0.0, 0.0]);
		let mut f = Follow::new(&c, 0);
		for _ in 0..600 {
			f.chase(&c, 1.0 / 60.0);
		}
		near(f.eye[0], 100.0 - 66.0, 0.1);
		near(f.eye[1], 36.0, 0.1);
		near(f.eye[2], 200.0, 0.1);
	}

	#[test]
	fn a_slow_car_keeps_the_camera_where_it_was() {
		// 12 m/s squared is under 150.
		let c = car([12.0, 0.0, 0.0]);
		let mut f = Follow::new(&c, 0);
		for _ in 0..600 {
			f.chase(&c, 1.0 / 60.0);
		}
		near(f.eye[0], 100.0, 0.1);
		near(f.eye[2], 200.0 - 80.0, 0.1);
	}

	#[test]
	fn catching_up_does_not_depend_on_the_frame_rate() {
		let c = car([0.0, 0.0, 30.0]);
		let run = |rate: i32| {
			let mut f = Follow::new(&c, 0);
			f.eye = [150.0, 80.0, 0.0];
			for _ in 0..rate {
				f.chase(&c, 0.5 / rate as f32);
			}
			f.eye
		};
		let (slow, fast) = (run(15), run(120));
		for a in 0..3 {
			near(slow[a], fast[a], 0.01);
		}
		// At the original's frame rate one frame goes a quarter of the way across.
		let mut f = Follow::new(&c, 0);
		f.eye[0] = 200.0;
		f.chase(&c, 1.0 / 30.0);
		near(f.eye[0], 175.0, 0.01);
	}
}
