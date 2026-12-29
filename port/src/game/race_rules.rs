//! The race's course: the countdown, the laps (game.ini [OPTIONS] Nrlaps; a highway stage,
//! Raser.ini [MAPS] field 0 = 0, is driven once: Gm_ini.cpp FUN_00449e20), the times and
//! the finish (Gm_clock.cpp, Tr_finis.cpp). Progress is counted in chunks along the road,
//! from the start line.

/// The original's arrest (reason 2, set after three warnings by its STATE_INIT_ARREST) is
/// left out: none of its transition tables nor any other code ever enters that state.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
	#[default]
	COUNTDOWN,
	RACING,
	FINISHED,
	TIME_UP,
	TOTAL_LOSS,
}

#[derive(Clone)]
pub struct RaceRules {
	pub phase: Phase,
	/// seconds until the start
	pub countdown: f32,
	/// seconds since GO
	pub since_go: f32,
	/// race time, seconds: from the player's reaching the start position
	pub time: f32,
	/// The clocks run: 0x457ab0, the StartPosition trigger's (13), starts them all, the
	/// opponents' too, when the player gets there.
	pub clock_on: bool,
	pub laps: i32,
	/// chunks in the stage
	pub chunks: i32,
	pub start: i32,
	pub finish: i32,
	pub circuit: bool,
	/// chunks driven from the start line (negative before it)
	pub progress: f32,
	/// the lap being driven, 1..
	pub lap: i32,
	pub lap_start: f32,
	pub lap_times: Vec<f32>,
	/// time since finishing
	pub finished_at: f32,

	/// The FinishValid trigger chunk (15), if the stage has one.
	valid: i32,
	/// The last of triggers 14 and 15 crossed was 15 (a lap only counts then).
	armed: bool,
	last_chunk: i32,
}

impl Default for RaceRules {
	fn default() -> Self {
		RaceRules {
			phase: Phase::COUNTDOWN,
			countdown: Self::COUNT_IN,
			since_go: 0.0,
			time: 0.0,
			clock_on: false,
			laps: 2,
			chunks: 0,
			start: 0,
			finish: 0,
			circuit: true,
			progress: 0.0,
			lap: 1,
			lap_start: 0.0,
			lap_times: Vec::new(),
			finished_at: 0.0,
			valid: -1,
			armed: false,
			last_chunk: 0,
		}
	}
}

impl RaceRules {
	pub const COUNTDOWN: Phase = Phase::COUNTDOWN;
	pub const RACING: Phase = Phase::RACING;
	pub const FINISHED: Phase = Phase::FINISHED;
	pub const TIME_UP: Phase = Phase::TIME_UP;
	pub const TOTAL_LOSS: Phase = Phase::TOTAL_LOSS;

	pub fn begin(
		&mut self,
		chunk_count: i32,
		start_chunk: i32,
		finish_chunk: i32,
		valid_chunk: i32,
		lap_count: i32,
		circuit: bool,
		car_chunk: i32,
	) {
		self.chunks = chunk_count.max(1);
		self.start = start_chunk;
		self.valid = valid_chunk;
		self.armed = false;
		self.finish = if finish_chunk < 0 { start_chunk } else { finish_chunk };
		self.circuit = circuit;
		self.laps = if self.circuit { lap_count.max(1) } else { 1 };
		self.last_chunk = car_chunk;
		let chunks = self.chunks;
		let d = ((car_chunk - self.start) % chunks + chunks) % chunks;
		self.progress = (if d > chunks / 2 { d - chunks } else { d }) as f32;
		self.phase = Phase::COUNTDOWN;
		self.countdown = Self::COUNT_IN;
		self.since_go = 0.0;
		self.time = 0.0;
		self.clock_on = self.progress >= 0.0;
		self.lap = 1;
		self.lap_start = 0.0;
		self.lap_times.clear();
		self.finished_at = 0.0;
	}

	/// 0x43c3d0: the engines start and 2.2 s go by, then 3, 2 and 1 show for 0.9 s each.
	const COUNT_IN: f32 = 2.2 + 3.0 * Self::DIGIT;
	const DIGIT: f32 = 0.9;

	/// The number at the lights, and how much of its time has gone (0..1).
	pub fn digit(&self) -> Option<(i32, f32)> {
		let left = self.countdown / Self::DIGIT;
		(self.phase == Phase::COUNTDOWN && left <= 3.0).then(|| {
			let n = left.ceil().max(1.0);
			(n as i32, n - left)
		})
	}

	/// Advances the clock and follows the car's chunk.
	pub fn update(&mut self, dt: f32, car_chunk: i32) {
		if self.phase == Phase::RACING {
			self.since_go += dt;
			if self.clock_on {
				self.time += dt;
			}
		}
		// Chunks moved since last time, the short way round the ring.
		let chunks = self.chunks;
		let mut d = ((car_chunk - self.last_chunk) % chunks + chunks) % chunks;
		if d > chunks / 2 {
			d -= chunks;
		}
		for i in 1..=d.abs() {
			self.cross((self.last_chunk + i * d.signum()).rem_euclid(chunks), d > 0);
		}
		self.last_chunk = car_chunk;
		self.progress += d as f32;
		match self.phase {
			Phase::COUNTDOWN => {
				self.countdown -= dt;
				if self.countdown <= 0.0 {
					self.phase = Phase::RACING;
					self.countdown = 0.0;
				}
			}
			Phase::RACING => {
				if !self.circuit && self.progress >= self.distance() as f32 {
					self.lap_times.push(self.time);
					self.phase = Phase::FINISHED;
				}
			}
			Phase::FINISHED | Phase::TIME_UP | Phase::TOTAL_LOSS => {
				self.finished_at += dt;
			}
		}
	}

	/// ai_new.cpp FUN_00412270: trigger 15 (FinishValid) arms, trigger 14 (finish) counts
	/// a lap when armed and driven forward; whether it counted or not, it disarms.
	fn cross(&mut self, chunk: i32, forward: bool) {
		if self.phase != Phase::RACING || !self.circuit {
			return;
		}
		if chunk == self.valid {
			self.armed = true;
		}
		if chunk != self.finish {
			return;
		}
		let counts = self.armed && forward;
		self.armed = false;
		if !counts {
			return;
		}
		self.lap_times.push(self.time - self.lap_start);
		self.lap_start = self.time;
		if self.lap >= self.laps {
			self.phase = Phase::FINISHED;
		} else {
			self.lap += 1;
		}
	}

	/// Whether the car has got to the start position.
	pub fn past_start(&self) -> bool {
		self.progress >= 0.0
	}

	/// The lap clock (Ovl_Statistics.cpp FUN_00496b10 shows timer 0, which Tr_finis.cpp
	/// FUN_00456a30 restarts every lap); the last lap's once finished.
	pub fn lap_time(&self) -> f32 {
		if self.phase == Phase::FINISHED {
			self.lap_times.last().copied().unwrap_or(self.time)
		} else {
			self.time - self.lap_start
		}
	}

	/// The race distance in chunks.
	pub fn distance(&self) -> i32 {
		if self.circuit {
			self.laps * self.chunks
		} else {
			// Never 0: a finish on the start line is a whole round away.
			(self.finish - self.start - 1).rem_euclid(self.chunks) + 1
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn drive(r: &mut RaceRules, chunk: &mut i32, steps: i32) {
		for _ in 0..steps.abs() {
			*chunk = (*chunk + steps.signum()).rem_euclid(100);
			r.update(0.5, *chunk);
			r.clock_on |= r.past_start();
		}
	}

	fn circuit(laps: i32) -> (RaceRules, i32) {
		let mut r = RaceRules::default();
		r.begin(100, 10, 10, 50, laps, true, 8);
		r.update(5.0, 8);
		assert_eq!(r.phase, RaceRules::RACING);
		(r, 8)
	}

	#[test]
	fn two_laps_of_a_circuit() {
		let (mut r, mut c) = circuit(2);
		assert_eq!(r.progress, -2.0);
		assert_eq!(r.distance(), 200);
		drive(&mut r, &mut c, 101);
		assert_eq!((r.lap, r.lap_times.len()), (1, 0));
		drive(&mut r, &mut c, 1);
		assert_eq!((r.lap, r.lap_times.len()), (2, 1));
		assert_eq!(r.lap_time(), 0.0);
		drive(&mut r, &mut c, 4);
		assert_eq!(r.lap_time(), 2.0);
		drive(&mut r, &mut c, 96);
		assert_eq!(r.phase, Phase::FINISHED);
		assert_eq!(r.lap_times, vec![50.0, 50.0]);
		assert_eq!(r.lap_time(), 50.0);
	}

	#[test]
	fn the_count_in_waits_for_the_engines() {
		let mut r = RaceRules::default();
		r.begin(100, 10, 10, 50, 2, true, 8);
		let mut shown = Vec::new();
		for i in 0..49i32 {
			assert_eq!(r.phase, RaceRules::COUNTDOWN);
			if let Some((n, gone)) = r.digit() {
				assert!((0.0..1.0).contains(&gone), "{gone}");
				if shown.last().is_none_or(|&(last, _)| last != n) {
					shown.push((n, i));
				}
			}
			r.update(0.1, 8);
		}
		r.update(0.01, 8);
		assert_eq!((r.phase, r.digit()), (RaceRules::RACING, None));
		assert_eq!(shown.iter().map(|s| s.0).collect::<Vec<_>>(), [3, 2, 1]);
		assert!([22, 31, 40].iter().zip(&shown).all(|(at, s)| (s.1 - at).abs() <= 1), "{shown:?}");
	}

	/// In a recording of the original the clock stands at 0 for some 5 s after GO.
	#[test]
	fn the_clock_waits_for_the_start_line() {
		let (mut r, mut c) = circuit(2);
		drive(&mut r, &mut c, 1);
		assert_eq!((r.lap_time(), r.since_go), (0.0, 0.5));
		drive(&mut r, &mut c, 3);
		assert_eq!((r.lap_time(), r.since_go), (1.0, 2.0));
	}

	#[test]
	fn the_finish_only_counts_after_finish_valid() {
		let (mut r, mut c) = circuit(2);
		// Over the line, back and over it again.
		drive(&mut r, &mut c, 5);
		drive(&mut r, &mut c, -5);
		drive(&mut r, &mut c, 5);
		assert_eq!(r.lap_times.len(), 0);
		// Armed at 50, but back over the line disarms.
		drive(&mut r, &mut c, 40);
		drive(&mut r, &mut c, -45);
		drive(&mut r, &mut c, 5);
		assert_eq!(r.lap_times.len(), 0);
	}

	#[test]
	fn triggers_skipped_in_one_step_still_count() {
		let (mut r, _) = circuit(2);
		for c in [48, 52, 90, 9, 12] {
			r.update(0.5, c);
		}
		assert_eq!(r.lap_times.len(), 1);
	}

	#[test]
	fn point_to_point_runs_once() {
		let mut r = RaceRules::default();
		r.begin(100, 90, 20, -1, 3, false, 90);
		assert!(!r.circuit);
		assert_eq!(r.laps, 1);
		assert_eq!(r.distance(), 30);
		let mut c = 90;
		r.update(5.0, c);
		drive(&mut r, &mut c, 29);
		assert_eq!(r.phase, Phase::RACING);
		drive(&mut r, &mut c, 1);
		assert_eq!(r.phase, Phase::FINISHED);
		assert_eq!(r.lap_time(), 15.0);
	}
}
