//! The race's sounds (snd_main.cpp, car_snd.cpp, ai_radio.cpp, csndeng.cpp, csndsrc.cpp):
//!
//!   sound.ini [SndTypes] n=  name, file, preload, volume (%), range, Doppler (%), groups;
//!                            the game refers to samples by name (cmrpm -> cmrpmm.wav)
//!   car_snd.ini [Car<n>]     a car's engine: GearA, GearB, Stat with a line per gear, the
//!                            Cylinders' pops and a line Cyl<n> per gear, Start,
//!                            MaxSpeedGear<n>
//!   Raser.ini [MUSIC]        the tunes, one after the other race by race; [SOUND] the
//!                            music, effects and police volumes (%)
//!
//! sound_lib places its sounds itself, on plain DirectSound buffers: volume by the
//! distance to the camera, pan by the direction, pitch by the closing speed (Doppler).
//! The port does the same on its mixer.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use crate::audio::mixer::{Mixer, Sample, decode_wav};
use crate::game::car::Car;
use crate::res::archive::{NamedArchive, find_file_ci};
use crate::xvga::inifile::{IniFile, atoi, split_fields};

/// sound_lib works in metres: positions times 0.1 (FUN_00450b30, FUN_004509b0).
const METRES: f32 = 0.1;

/// Metres a second (0x5771a4).
const SPEED_OF_SOUND: f32 = 340.0;

/// What the radio takes off the music and the effects while it speaks (FUN_0041c0f0).
const DUCK: i32 = 30;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Group {
	Music,
	Cops,
	/// everything else
	Effects,
}

/// A line of sound.ini [SndTypes] (FUN_0049fc40).
#[derive(Clone, Debug)]
struct SndType {
	file: String,
	/// 0..100
	volume: i32,
	/// metres; 0: never heard when positioned
	range: i32,
	/// percent; 0: no Doppler
	doppler: i32,
	group: Group,
}

impl SndType {
	fn parse(f: &[String]) -> Option<(String, SndType)> {
		if f.len() < 5 || f[0].is_empty() {
			return None;
		}
		let in_group = |n: &str| f.get(6).is_some_and(|g| g.split('|').any(|p| p.trim().eq_ignore_ascii_case(n)));
		let group = if in_group("MUSIC") {
			Group::Music
		} else if in_group("COPS") {
			Group::Cops
		} else {
			Group::Effects
		};
		let t = SndType {
			file: f[1].clone(),
			volume: atoi(&f[3]).clamp(0, 100),
			range: atoi(&f[4]),
			doppler: f.get(5).map_or(0, |v| atoi(v)),
			group,
		};
		Some((lower(&f[0]), t))
	}
}

/// The volume of a source in percent (FUN_0049e660): its own, its type's, its group's.
fn percent(current: i32, local: i32, group: i32) -> i32 {
	current * local / 100 * group / 100
}

/// ... in hundredths of a decibel (FUN_0049e370): 100% is -1 dB, 0% is -40 dB.
fn millibels(percent: i32) -> i32 {
	(percent - 100) * 3900 / 100 - 100
}

fn gain(percent: i32) -> f32 {
	10f32.powf(millibels(percent) as f32 / 2000.0)
}

/// A pitch offset in percent as a playback speed (FUN_0049e3f0); DirectSound's
/// 100..100000 Hz.
fn speed(rate: i32, percent: i32) -> f32 {
	(rate * percent / 100 + rate).clamp(100, 100000) as f32 / rate as f32
}

/// Volume in percent at a distance (FUN_0049e7d0), None out of range (FUN_0049e890).
fn attenuation(metres: f32, range: i32) -> Option<i32> {
	(metres < range as f32).then(|| (100 - metres as i32 * 100 / range).clamp(0, 100))
}

/// The line of a gear table for a speed (FUN_0042f3e0): the first gear whose top speed is
/// not under it, else the last.
fn gear_entry(tops: &[i32], speed: i32) -> usize {
	tops.iter().position(|&t| t >= speed).unwrap_or(tops.len().saturating_sub(1))
}

/// Where the speed lies in its gear, 0..1 (FUN_0042f120, FUN_0042f220): from the top speed
/// of the gear below (the first from 0) to its own.
fn gear_fraction(tops: &[i32], gear: usize, speed: i32) -> f64 {
	let Some(&top) = tops.get(gear) else { return 0.0 };
	let low = if gear == 0 { 0 } else { tops[gear - 1] };
	((speed - low) as f64 / (top - low) as f64).clamp(0.0, 1.0)
}

/// A value of a gear line, between its ends.
fn between(lo: i32, hi: i32, f: f64) -> i32 {
	lo + ((hi - lo) as f64 * f) as i32
}

/// DirectSound's pan, in hundredths of a decibel, for the sine of a source's angle
/// (FUN_0049e750): 10^(2|x| + 2), to the right when positive.
fn pan_millibels(x: f32) -> i32 {
	let p = 10f64.powf(2.0 * x.abs() as f64 + 2.0) as i32;
	if x < 0.0 { -p } else { p }.clamp(-10000, 10000)
}

/// ... for the mixer, which takes off the far side 1 - |pan| of its volume.
fn mixer_pan(millibels: i32) -> f32 {
	(1.0 - 10f32.powf(-millibels.abs() as f32 / 2000.0)).copysign(millibels as f32)
}

/// The pitch offset in percent (FUN_0049e6f0): `dir` is from the listener to the source,
/// the velocities are in m/s.
fn doppler(dir: &[f32; 3], source: &[f32; 3], listener: &[f32; 3], percent: i32) -> i32 {
	let away: f32 = (0..3).map(|i| (source[i] - listener[i]) * dir[i]).sum();
	(-away / SPEED_OF_SOUND * percent as f32) as i32
}

/// The next tune (FUN_0044ad40): the one after the last played, round again at the end.
fn next_tune(last: i32, count: i32) -> i32 {
	let i = (last + 1).max(0);
	if i >= count { 0 } else { i }
}

/// Where the camera is and looks, and how fast the player's car goes (FUN_004509b0).
#[derive(Clone, Copy)]
struct Listener {
	pos: [f32; 3],
	look: [f32; 3],
	vel: [f32; 3],
}

impl Listener {
	/// Distance in metres to a place in the world, the way to it, and the sine of its angle
	/// to the look vector, right positive (FUN_0049e890, FUN_0049e750).
	fn hear(&self, at: &[f32; 3]) -> (f32, [f32; 3], f32) {
		let d = [0, 1, 2].map(|i| at[i] - self.pos[i]);
		let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
		let dir = if len == 0.0 { [0.0, 1.0, 0.0] } else { d.map(|v| v / len) };
		(len * METRES, dir, dir[0] * self.look[2] - dir[2] * self.look[0])
	}
}

/// A sound source (csndsrc.cpp): plays one sample at a time.
#[derive(Clone)]
struct Source {
	name: String,
	/// the mixer's (0: not started)
	voice: i32,
	/// 0..100
	volume: i32,
	/// percent offset
	pitch: i32,
	/// the mixer's, -1..1
	pan: f32,
}

/// The engine's pops (car_snd.ini Cylinders): samples, and per gear the least and most
/// time between two in ms and the least and most volume (FUN_0042f220).
#[derive(Default)]
struct Pops {
	names: Vec<String>,
	ranges: Vec<[i32; 4]>,
	/// when the last one was, seconds
	last: f32,
	/// the C library's rand()
	seed: u32,
}

impl Pops {
	fn rand(&mut self) -> u32 {
		self.seed = self.seed.wrapping_mul(0x343fd).wrapping_add(0x269ec3);
		(self.seed >> 16) & 0x7fff
	}

	/// The sample to pop now and its volume, if it is time for one.
	fn next(&mut self, gear: usize, f: f64, clock: f32) -> Option<(String, i32)> {
		if self.names.is_empty() || self.ranges.is_empty() {
			return None;
		}
		let e = self.ranges[gear.min(self.ranges.len() - 1)];
		// The original draws a number it does not use.
		self.rand();
		if clock - self.last < between(e[0], e[1], f) as f32 * 0.001 {
			return None;
		}
		self.last = clock;
		let i = self.rand() as usize % self.names.len();
		Some((self.names[i].clone(), between(e[2], e[3], f)))
	}
}

/// Samples taken in turn (FUN_0041c610).
#[derive(Default)]
struct Turns {
	names: Vec<String>,
	at: usize,
}

impl Turns {
	fn next(&mut self) -> Option<String> {
		self.at = (self.at + 1) % self.names.len().max(1);
		self.names.get(self.at).cloned()
	}
}

/// What the radio has left to say, a sample at a time (FUN_0041c150).
enum Line {
	/// START_PURSUIT_<n>
	Pursuit,
	/// R<car><n>: the player's car
	Car,
	/// CE<stage>L<n>: where it was last seen
	Place,
	/// CSTAY_<n>
	Stay,
	/// CPA<car>_<n>: the player's car calls out
	Taunt,
	/// MEGA_<n>, from the police car: where it is and how fast
	Megaphone([f32; 3], [f32; 3]),
	/// A sample by name; whether the rest is turned down for it.
	Sample(String, bool),
}

pub struct RaceSound {
	rcs: Option<Rc<NamedArchive>>,
	types: BTreeMap<String, SndType>,
	/// sound.ini's numbers for them
	numbers: BTreeMap<String, String>,
	cache: BTreeMap<String, Option<Arc<Sample>>>,
	tunes: Vec<String>,
	last_tune: i32,
	/// car_snd.ini Start (the engine starting). Its SwitchGear is loaded by the original but
	/// never played.
	start_name: String,
	/// GearA, GearB, Stat: the sample, and per gear min and max pitch, min and max volume.
	layers: Vec<(String, Vec<[i32; 4]>)>,
	layer_voices: Vec<i32>,
	/// MaxSpeedGear<n>, km/h
	gear_speeds: Vec<i32>,
	pops: Pops,
	started: bool,
	/// percent
	music_volume: i32,
	sfx_volume: i32,
	police_volume: i32,
	ducked: bool,
	listener: Listener,
	/// Handles are the index plus one.
	sources: Vec<Option<Source>>,
	/// Every type has one source of its own (InitSndFxEngine): its handle, by name.
	statics: BTreeMap<String, i32>,
	radio: VecDeque<Line>,
	/// the source speaking (0: none)
	speaking: i32,
	radio_busy: bool,
	/// ... with a line of the communicator's.
	radio_talk: bool,
	pursuit: Turns,
	stay: Turns,
	mega: Turns,
	car_names: Turns,
	taunts: Turns,
	places: BTreeMap<i32, String>,
	place: i32,
	on: bool,
}

impl Default for RaceSound {
	fn default() -> Self {
		RaceSound {
			rcs: None,
			types: BTreeMap::new(),
			numbers: BTreeMap::new(),
			cache: BTreeMap::new(),
			tunes: Vec::new(),
			last_tune: -1,
			start_name: String::new(),
			layers: Vec::new(),
			layer_voices: Vec::new(),
			gear_speeds: Vec::new(),
			pops: Pops { seed: 1, ..Default::default() },
			started: false,
			music_volume: 90,
			sfx_volume: 90,
			police_volume: 90,
			ducked: false,
			listener: Listener { pos: [0.0; 3], look: [0.0, 0.0, 1.0], vel: [0.0; 3] },
			sources: Vec::new(),
			statics: BTreeMap::new(),
			radio: VecDeque::new(),
			speaking: 0,
			radio_busy: false,
			radio_talk: false,
			pursuit: Turns::default(),
			stay: Turns::default(),
			mega: Turns::default(),
			car_names: Turns::default(),
			taunts: Turns::default(),
			places: BTreeMap::new(),
			place: 0,
			on: false,
		}
	}
}

fn lower(s: &str) -> String {
	s.to_ascii_lowercase()
}

impl RaceSound {
	/// `car_sound` is the car's sound set: the fifth field of its CAR_CFG.INI line
	/// (gm_init.cpp takes it from the car record's +0x44).
	pub fn load(&mut self, dir: &str, archive: &Rc<NamedArchive>, car_sound: i32) -> bool {
		self.rcs = Some(archive.clone());
		let mut snd = IniFile::default();
		let mut car = IniFile::default();
		let mut raser = IniFile::default();
		let p = find_file_ci(dir, "sound.ini");
		if !p.is_empty() && snd.load(&p) {
			for k in snd.keys("SndTypes") {
				if let Some((name, t)) = SndType::parse(&split_fields(&snd.get("SndTypes", &k), ',')) {
					self.numbers.insert(format!("#{k}"), name.clone());
					self.types.insert(name, t);
				}
			}
		}
		let p = find_file_ci(dir, "car_snd.ini");
		if !p.is_empty() && car.load(&p) {
			self.load_engine(&car, &format!("Car{car_sound}"));
		}
		let p = find_file_ci(dir, "Raser.ini");
		if !p.is_empty() && raser.load(&p) {
			self.music_volume = raser.get_int("SOUND", "MUSICVOLUME", 90).clamp(0, 100);
			self.sfx_volume = raser.get_int("SOUND", "SFXVOLUME", 90).clamp(0, 100);
			self.police_volume = raser.get_int("SOUND", "POLICEVOLUME", 90).clamp(0, 100);
			self.on = raser.get_int("SOUND", "ON", 1) != 0;
			self.last_tune = raser.get_int("MUSIC", "LAST", -1);
			for i in 0..raser.get_int("MUSIC", "COUNT", 0) {
				self.tunes.push(raser.get("MUSIC", &i.to_string()));
			}
		}
		// Testing: A2_SOUND=0 keeps quiet.
		if let Ok(e) = std::env::var("A2_SOUND") {
			self.on = self.on && !e.starts_with('0');
		}
		if !self.on || !Mixer::get().open() {
			return false;
		}
		for n in self.layers.iter().map(|l| l.0.clone()).chain(self.pops.names.clone()).collect::<Vec<_>>() {
			if self.sample(&n).is_none() {
				eprintln!("sound: no sample {}", n);
			}
		}
		true
	}

	/// FUN_0042eea0.
	fn load_engine(&mut self, car: &IniFile, sec: &str) {
		self.start_name = car.get(sec, "Start");
		let gears = car.get_int(sec, "NrGears", 0);
		let lines = |prefix: &str| {
			(0..gears)
				.map(|g| split_fields(&car.get(sec, &format!("{prefix}{g}")), ','))
				.take_while(|f| f.len() >= 4)
				.map(|f| [0, 1, 2, 3].map(|i| atoi(&f[i])))
				.collect::<Vec<_>>()
		};
		for prefix in ["GearA", "GearB", "Stat"] {
			let sample = car.get(sec, prefix);
			let ranges = lines(prefix);
			if !sample.is_empty() && !ranges.is_empty() {
				self.layers.push((sample, ranges));
			}
		}
		self.pops.names = split_fields(&car.get(sec, "Cylinders"), ',').into_iter().filter(|n| !n.is_empty()).collect();
		self.pops.ranges = lines("Cyl");
		self.gear_speeds = (0..gears).map(|g| car.get_int(sec, &format!("MaxSpeedGear{g}"), 0)).collect();
	}

	/// The radio's samples (FUN_0041aa80, FUN_0041b220): for the car's sound set, the stage
	/// and the places (road triggers 48..57) on it.
	pub fn load_radio(&mut self, car_sound: i32, stage: i32, places: &[i32], seed: u32) {
		let known = |types: &BTreeMap<String, SndType>, prefix: &str, max: i32| {
			let names: Vec<String> =
				(0..max).map(|i| format!("{prefix}{i}")).take_while(|n| types.contains_key(&lower(n))).collect();
			Turns { at: seed as usize % names.len().max(1), names }
		};
		self.pursuit = known(&self.types, "START_PURSUIT_", 8);
		self.stay = known(&self.types, "CSTAY_", 6);
		self.mega = known(&self.types, "MEGA_", 8);
		if let Some(t) = self.types.get(&format!("racer_{car_sound}")).cloned()
			&& let Some(end) = t.file.find('1')
		{
			for i in 0..8 {
				let file = format!("{}{}.wav", &t.file[..end], i + 1);
				if self.has_file(&file) {
					let name = format!("R{car_sound}{i}");
					self.types.insert(lower(&name), SndType { file, ..t.clone() });
					self.car_names.names.push(name);
				}
			}
		}
		for &p in places {
			let name = format!("CE{stage}L{p}");
			let file = format!("{name}.wav");
			if self.has_file(&file) {
				self.add_type(&name, "COPRADIO", &file);
				self.places.insert(p, name);
			}
		}
	}

	/// What the player's car calls out (FUN_0041bde0, FUN_0041b9d0): CPA<car>_<n> from 00
	/// up to the first missing, at most sixteen. Only the cars 0..=opponents are loaded.
	/// The CCO_ and CBP_ families loaded beside them are never asked for (no call of
	/// FUN_0041be70 with 6, 7 or 8), so they are left out.
	pub fn load_taunts(&mut self, car: i32, opponents: i32, seed: u32) {
		let mut names = Vec::new();
		if (0..=opponents).contains(&car) {
			for i in 0..16 {
				let name = format!("CPA{car:02}_{i:02}");
				let file = format!("{name}.WAV");
				if !self.has_file(&file) {
					break;
				}
				self.add_type(&name, "POSITION_SWITCH", &file);
				names.push(name);
			}
		}
		// FUN_0041c660: the turn starts at rand() % 16.
		self.taunts = Turns { at: seed as usize % 16, names };
	}

	fn has_file(&self, file: &str) -> bool {
		self.rcs.as_ref().is_some_and(|r| r.read(file).is_some())
	}

	/// A type made at run time, with another's volume, range and groups (FUN_0049f030).
	fn add_type(&mut self, name: &str, like: &str, file: &str) {
		let key = lower(name);
		if !self.types.contains_key(&key)
			&& let Some(t) = self.types.get(&lower(like)).cloned()
		{
			self.types.insert(key, SndType { file: file.to_string(), ..t });
		}
	}

	/// A sound by its type's name or number ("#13"); or a file ("cow.wav"), by a type that
	/// has it.
	fn type_of(&self, name: &str) -> SndType {
		let mut key = lower(name);
		if let Some(n) = self.numbers.get(&key) {
			key = n.clone();
		}
		if let Some(t) = self.types.get(&key) {
			return t.clone();
		}
		if key.ends_with(".wav") {
			if let Some(t) = self.types.values().find(|t| lower(&t.file) == key) {
				return t.clone();
			}
			// Not in sound.ini: the port's own range.
			return SndType { file: key, volume: 100, range: 60, doppler: 0, group: Group::Effects };
		}
		SndType { file: format!("{name}.wav"), volume: 100, range: 0, doppler: 0, group: Group::Effects }
	}

	fn sample(&mut self, name: &str) -> Option<Arc<Sample>> {
		let key = lower(name);
		if let Some(c) = self.cache.get(&key) {
			return c.clone();
		}
		let file = self.type_of(name).file;
		let s = self.rcs.as_ref().and_then(|r| r.read(&file)).and_then(|b| decode_wav(&b));
		self.cache.insert(key, s.clone());
		s
	}

	/// The player's volumes (0..1), in place of Raser.ini's; negative keeps those.
	pub fn volumes(&mut self, music: f32, sfx: f32, police: f32) {
		for (v, to) in [(music, &mut self.music_volume), (sfx, &mut self.sfx_volume), (police, &mut self.police_volume)]
		{
			if v >= 0.0 {
				*to = ((v * 100.0).round() as i32).clamp(0, 100);
			}
		}
	}

	/// FUN_00450870, FUN_004508a0; FUN_0041c0f0 while the radio speaks.
	fn group_volume(&self, g: Group) -> i32 {
		let duck = if self.ducked { DUCK } else { 0 };
		match g {
			Group::Music => (self.music_volume - duck).max(0),
			Group::Effects => (self.sfx_volume - duck).max(0),
			Group::Cops => self.police_volume,
		}
	}

	/// The camera, for what is positioned: where it is and what it looks at.
	pub fn listen(&mut self, eye: &[f32; 3], target: &[f32; 3]) {
		let d = [0, 1, 2].map(|i| target[i] - eye[i]);
		let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
		self.listener.pos = *eye;
		if len > 0.0 {
			self.listener.look = d.map(|v| v / len);
		}
	}

	fn create(&mut self, name: &str) -> i32 {
		let s = Source { name: name.to_string(), voice: 0, volume: 100, pitch: 0, pan: 0.0 };
		if let Some(i) = self.sources.iter().position(|s| s.is_none()) {
			self.sources[i] = Some(s);
			return i as i32 + 1;
		}
		self.sources.push(Some(s));
		self.sources.len() as i32
	}

	fn static_source(&mut self, name: &str) -> i32 {
		let key = lower(name);
		if let Some(&h) = self.statics.get(&key) {
			return h;
		}
		let h = self.create(name);
		self.statics.insert(key, h);
		h
	}

	fn source(&self, handle: i32) -> Option<&Source> {
		self.sources.get((handle - 1) as usize)?.as_ref()
	}

	fn source_mut(&mut self, handle: i32) -> Option<&mut Source> {
		self.sources.get_mut((handle - 1) as usize)?.as_mut()
	}

	fn playing(&self, handle: i32) -> bool {
		self.source(handle).is_some_and(|s| Mixer::get().playing(s.voice))
	}

	/// Volume, speed and pan for the mixer.
	fn levels(&self, s: &Source, rate: i32) -> (f32, f32, f32) {
		let t = self.type_of(&s.name);
		(gain(percent(s.volume, t.volume, self.group_volume(t.group))), speed(rate, s.pitch), s.pan)
	}

	/// Starts a source, unless it is playing already (FUN_0049e550).
	fn start(&mut self, handle: i32, looping: bool) {
		if !self.on || self.playing(handle) {
			return;
		}
		let Some(s) = self.source(handle).cloned() else { return };
		let Some(sample) = self.sample(&s.name) else { return };
		let (vol, pitch, pan) = self.levels(&s, sample.rate);
		let voice = Mixer::get().play(Some(sample), vol, looping, pitch, pan);
		if let Some(s) = self.source_mut(handle) {
			s.voice = voice;
		}
	}

	/// Passes a source's volume, pitch and pan on to the mixer.
	fn apply(&mut self, handle: i32) {
		let Some(s) = self.source(handle).cloned() else { return };
		if s.voice == 0 {
			return;
		}
		let Some(sample) = self.sample(&s.name) else { return };
		let (vol, pitch, pan) = self.levels(&s, sample.rate);
		Mixer::get().set(s.voice, vol, pitch, pan);
	}

	fn duck(&mut self, on: bool) {
		if self.ducked != on {
			self.ducked = on;
			for h in 1..=self.sources.len() as i32 {
				self.apply(h);
			}
		}
	}

	/// The race's tune, looping (FUN_00450de0): the one after `last` (negative: after
	/// Raser.ini's LAST). The one chosen, played or not, to go on from the next time.
	pub fn start_music(&mut self, last: i32) -> Option<i32> {
		if self.tunes.is_empty() {
			return None;
		}
		let i = next_tune(if last >= 0 { last } else { self.last_tune }, self.tunes.len() as i32);
		if self.music_volume > 0 {
			let h = self.static_source(&self.tunes[i as usize].clone());
			self.start(h, true);
		}
		Some(i)
	}

	/// A sample by its sound.ini name, played once (FUN_00450950); nothing if it still is.
	pub fn effect(&mut self, name: &str) {
		let h = self.static_source(name);
		self.start(h, false);
	}

	pub fn stop_effect(&mut self, name: &str) {
		let h = self.static_source(name);
		if let Some(s) = self.source(h) {
			Mixer::get().stop(s.voice);
		}
	}

	/// ... from a place in the world, if that is in range (FUN_00450c90): volume, pan and
	/// pitch stay as they were when it started.
	pub fn effect_at(&mut self, name: &str, at: &[f32; 3], vel: &[f32; 3]) {
		let h = self.static_source(name);
		if !self.playing(h) && self.place_source(h, at, vel) {
			self.start(h, false);
		}
	}

	/// Whether the source is in range, its volume, pan and pitch then set (FUN_0049e890).
	fn place_source(&mut self, handle: i32, at: &[f32; 3], vel: &[f32; 3]) -> bool {
		let (d, dir, side) = self.listener.hear(at);
		let Some(t) = self.source(handle).map(|s| self.type_of(&s.name)) else { return false };
		let Some(volume) = attenuation(d, t.range) else { return false };
		let pitch = doppler(&dir, vel, &self.listener.vel, t.doppler);
		if let Some(s) = self.source_mut(handle) {
			s.volume = volume;
			s.pan = mixer_pan(pan_millibels(side));
			s.pitch = pitch;
		}
		true
	}

	/// A looping sample (e.g. a siren) where its owner is now, every frame (FUN_00450b30):
	/// started when it comes in range, stopped when it leaves.
	pub fn positioned(&mut self, voice: &mut i32, name: &str, at: &[f32; 3], vel: &[f32; 3]) {
		if !self.on {
			return;
		}
		if *voice == 0 {
			// Only what is heard takes a source.
			if attenuation(self.listener.hear(at).0, self.type_of(name).range).is_none() {
				return;
			}
			*voice = self.create(name);
		}
		if self.place_source(*voice, at, vel) {
			self.start(*voice, true);
			self.apply(*voice);
		} else {
			self.stop_voice(*voice);
			*voice = 0;
		}
	}

	/// Whether the effects are on at all; the tyres only squeal then (FUN_0044e790).
	pub fn has_effects(&self) -> bool {
		self.sfx_volume > 0
	}

	/// A looping sample that is not placed; its voice, for set() and stop_voice().
	pub fn r#loop(&mut self, name: &str) -> i32 {
		if !self.on {
			return 0;
		}
		let h = self.create(name);
		self.start(h, true);
		h
	}

	/// Volume (0..100) and pitch offset (%) of a voice.
	pub fn set(&mut self, voice: i32, volume: i32, pitch: i32) {
		if let Some(s) = self.source_mut(voice) {
			s.volume = volume.clamp(0, 100);
			s.pitch = pitch;
			self.apply(voice);
		}
	}

	pub fn stop_voice(&mut self, voice: i32) {
		if let Some(s) = self.source(voice) {
			Mixer::get().stop(s.voice);
			self.sources[(voice - 1) as usize] = None;
		}
	}

	/// The communicator's sample, as a type like COMMUNICATOR_SOUND.
	pub fn communicator(&mut self, sample: &str) -> String {
		self.add_type(sample, "COMMUNICATOR_SOUND", &format!("{sample}.wav"));
		sample.to_string()
	}

	/// The communicator speaks, unless the police radio does (FUN_00489800). Over its own
	/// last line it starts at once, that one playing on (0x41c084).
	pub fn say(&mut self, sample: &str) {
		let name = self.communicator(sample);
		if self.radio_busy && self.radio_talk {
			self.radio.clear();
			self.radio.push_back(Line::Sample(name, false));
		} else if !self.radio_busy {
			self.request([Line::Sample(name, false)]);
			self.radio_talk = self.radio_busy;
		}
	}

	/// A police car sets off after the player.
	pub fn pursuit(&mut self) {
		self.request([Line::Pursuit, Line::Car, Line::Place, Line::Stay]);
	}

	/// The T key (FUN_0044ee00's "CM_KEYB_T", radio message 9), for as long as it is
	/// held: the next of the player's car's lines, the rest not turned down for it.
	pub fn taunt(&mut self) {
		self.request([Line::Taunt]);
	}

	/// A police car's megaphone.
	pub fn megaphone(&mut self, at: &[f32; 3], vel: &[f32; 3]) {
		self.request([Line::Megaphone(*at, *vel)]);
	}

	/// The player passed a road trigger; 48..57 are the radio's places (FUN_0041aa60).
	pub fn passed(&mut self, trigger: i32) {
		if (48..=57).contains(&trigger) {
			self.place = trigger - 48;
		}
	}

	/// One thing at a time: what comes while the radio is busy is lost (FUN_0041be70).
	fn request<const N: usize>(&mut self, lines: [Line; N]) {
		if self.on && !self.radio_busy {
			self.radio_busy = true;
			self.radio.extend(lines);
		}
	}

	/// The radio, every frame (FUN_0041c150): sample after sample, the rest turned down;
	/// one missing ends it.
	pub fn update(&mut self) {
		let next_talk = self.radio_talk && !self.radio.is_empty();
		if !self.radio_busy || (self.playing(self.speaking) && !next_talk) {
			return;
		}
		let mut at = None;
		let mut quiet = true;
		let name = match self.radio.pop_front() {
			Some(Line::Pursuit) => self.pursuit.next(),
			Some(Line::Car) => self.car_names.next(),
			Some(Line::Place) => self.places.get(&self.place).cloned(),
			Some(Line::Stay) => self.stay.next(),
			Some(Line::Taunt) => {
				quiet = false;
				self.taunts.next()
			}
			Some(Line::Megaphone(p, v)) => {
				at = Some((p, v));
				self.mega.next()
			}
			Some(Line::Sample(n, q)) => {
				quiet = q;
				Some(n)
			}
			None => None,
		};
		let Some(name) = name else {
			self.radio.clear();
			self.radio_busy = false;
			self.radio_talk = false;
			self.speaking = 0;
			self.duck(false);
			return;
		};
		if quiet {
			self.duck(true);
		}
		self.speaking = self.static_source(&name);
		match at {
			Some((p, v)) => self.effect_at(&name, &p, &v),
			None => self.effect(&name),
		}
	}

	/// The engine starting (FUN_0042f0a0).
	pub fn start_engine(&mut self) {
		self.started = true;
		let s = self.start_name.clone();
		if !s.is_empty() {
			self.effect(&s);
		}
	}

	/// The player's engine, every frame (FUN_0042f3e0): once the starting is heard, three
	/// samples at a pitch and volume between the ends of their gear's line, by where the
	/// car's forward speed lies in that gear, and the pops. The car is the listener's too
	/// (FUN_004509b0). `clock` is the race's, in seconds.
	pub fn engine(&mut self, car: &Car, clock: f32) {
		self.listener.vel = car.vel;
		if !self.on || !self.started {
			return;
		}
		if !self.start_name.is_empty() {
			let h = self.static_source(&self.start_name.clone());
			if self.playing(h) {
				return;
			}
		}
		if self.layer_voices.is_empty() {
			for n in self.layers.iter().map(|l| l.0.clone()).collect::<Vec<_>>() {
				let v = self.r#loop(&n);
				self.layer_voices.push(v);
			}
		}
		let forward = car.axes().2;
		let speed = ((0..3).map(|i| car.vel[i] * forward[i]).sum::<f32>() * 3.6) as i32;
		let gear = gear_entry(&self.gear_speeds, speed);
		let f = gear_fraction(&self.gear_speeds, gear, speed);
		for i in 0..self.layers.len() {
			let ranges = &self.layers[i].1;
			let e = ranges[gear.min(ranges.len() - 1)];
			self.set(self.layer_voices[i], between(e[2], e[3], f), between(e[0], e[1], f));
		}
		if let Some((name, volume)) = self.pops.next(gear, f, clock) {
			let h = self.static_source(&name);
			self.start(h, false);
			self.set(h, volume, 0);
		}
	}

	pub fn stop(&mut self) {
		Mixer::get().stop_all();
		self.sources.clear();
		self.statics.clear();
		self.layer_voices.clear();
		self.radio.clear();
		self.radio_busy = false;
		self.radio_talk = false;
		self.speaking = 0;
		self.ducked = false;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_communicator_talks_over_itself_but_not_the_police() {
		let mut s = sounds(&[]);
		s.say("a");
		s.say("b");
		assert!(s.radio.len() == 1 && matches!(&s.radio[0], Line::Sample(n, false) if n == "b"));
		s.pursuit();
		assert_eq!(s.radio.len(), 1);
		s.update();
		s.update();
		s.pursuit();
		s.say("c");
		assert_eq!(s.radio.len(), 4);
	}

	fn typ(line: &str) -> (String, SndType) {
		SndType::parse(&split_fields(line, ',')).unwrap()
	}

	fn sounds(lines: &[&str]) -> RaceSound {
		let mut s = RaceSound { on: true, ..Default::default() };
		s.types.extend(lines.iter().map(|l| typ(l)));
		s
	}

	#[test]
	fn reads_a_sound_type() {
		let (name, t) = typ("TURBO, turbo.wav, 1, 80, 120, 0, SFX|CAR");
		assert_eq!((name.as_str(), t.file.as_str(), t.volume, t.range), ("turbo", "turbo.wav", 80, 120));
		assert_eq!(t.group, Group::Effects);
		assert_eq!(typ("a,b,0,100,0,0,MUSIC").1.group, Group::Music);
		assert_eq!(typ("a,b,0,100,0,0,CARS | cops").1.group, Group::Cops);
		assert!(SndType::parse(&split_fields("38", ',')).is_none());
	}

	#[test]
	fn volume_is_in_decibels() {
		assert_eq!(percent(100, 100, 100), 100);
		// Each step is rounded down.
		assert_eq!(percent(99, 99, 50), 49);
		assert_eq!(millibels(100), -100);
		assert_eq!(millibels(50), -2050);
		assert_eq!(millibels(0), -4000);
		assert!((gain(0) - 0.01).abs() < 1e-6);
	}

	#[test]
	fn pitch_stays_within_directsound() {
		assert_eq!(speed(22050, 0), 1.0);
		assert_eq!(speed(22050, 100), 2.0);
		assert_eq!(speed(20000, -100), 100.0 / 20000.0);
		assert_eq!(speed(44100, 900), 100000.0 / 44100.0);
	}

	#[test]
	fn fades_over_the_range_in_metres() {
		assert_eq!(attenuation(0.0, 200), Some(100));
		assert_eq!(attenuation(50.9, 200), Some(75));
		assert_eq!(attenuation(199.9, 200), Some(1));
		assert_eq!(attenuation(200.0, 200), None);
		assert_eq!(attenuation(0.0, 0), None);
		let mut s = RaceSound::default();
		s.listen(&[0.0, 0.0, 0.0], &[0.0, 0.0, 5.0]);
		assert_eq!(s.listener.hear(&[100.0, 0.0, 0.0]), (10.0, [1.0, 0.0, 0.0], 1.0));
		assert_eq!(s.listener.hear(&[-100.0, 0.0, 0.0]).2, -1.0);
		assert_eq!(s.listener.hear(&[0.0, 0.0, 100.0]).2, 0.0);
	}

	#[test]
	fn gear_lines_go_by_the_speed() {
		let tops = [40, 80, 120];
		assert_eq!([0, 40, 41, 120, 200].map(|v| gear_entry(&tops, v)), [0, 0, 1, 2, 2]);
		assert_eq!(gear_entry(&[], 50), 0);
	}

	#[test]
	fn reads_a_gear_table() {
		let mut ini = IniFile::default();
		for (k, v) in [
			("NrGears", "2"),
			("GearA", "cmrpm"),
			("GearA0", "-20,10,60,80"),
			("GearA1", "0,30,70,90"),
			("GearA2", "1,2,3,4"),
		] {
			ini.set("Car1", k, v);
		}
		ini.set("Car1", "MaxSpeedGear0", "60");
		ini.set("Car1", "MaxSpeedGear1", "120");
		let mut s = RaceSound::default();
		s.load_engine(&ini, "Car1");
		assert_eq!(s.layers, vec![("cmrpm".to_string(), vec![[-20, 10, 60, 80], [0, 30, 70, 90]])]);
		assert_eq!(s.gear_speeds, vec![60, 120]);
	}

	#[test]
	fn tunes_take_turns() {
		assert_eq!(next_tune(-1, 3), 0);
		assert_eq!(next_tune(1, 3), 2);
		assert_eq!(next_tune(2, 3), 0);
		assert_eq!(next_tune(-5, 3), 0);
		let mut s = RaceSound { tunes: vec!["a".into(), "b".into()], last_tune: 0, ..Default::default() };
		assert_eq!(s.start_music(-1), Some(1));
		assert_eq!(s.start_music(1), Some(0));
	}

	#[test]
	fn the_radio_turns_the_rest_down() {
		let mut s = sounds(&["ARREST_1A,a.wav,0,100,0,0,COPS", "MEGA_0,m.wav,0,100,50,0,COPS"]);
		s.volumes(0.2, 0.9, 0.7);
		s.request([Line::Sample("ARREST_1A".to_string(), true)]);
		s.update();
		assert_eq!(s.group_volume(Group::Effects), 60);
		assert_eq!(s.group_volume(Group::Music), 0);
		assert_eq!(s.group_volume(Group::Cops), 70);
		// Nothing plays without a mixer, so the next step ends it.
		s.update();
		assert_eq!(s.group_volume(Group::Effects), 90);
		assert!(!s.radio_busy);
	}

	#[test]
	fn the_radio_says_one_thing_at_a_time() {
		let mut s = sounds(&["START_PURSUIT_0,a.wav,0,100,0,0,COPS", "START_PURSUIT_1,b.wav,0,100,0,0,COPS"]);
		s.load_radio(0, 0, &[], 0);
		assert_eq!(s.pursuit.names.len(), 2);
		s.pursuit();
		s.megaphone(&[0.0; 3], &[0.0; 3]);
		assert_eq!(s.radio.len(), 4);
		s.update();
		assert_eq!(s.source(s.speaking).unwrap().name, "START_PURSUIT_1");
		// No sample for the car: the rest goes unsaid.
		s.update();
		assert!(!s.radio_busy && s.radio.is_empty());
	}

	#[test]
	fn sources_out_of_range_are_given_up() {
		let mut s = sounds(&["POLITIE_SIRENE,s.wav,0,100,100,0,SFX"]);
		let mut v = 0;
		s.positioned(&mut v, "POLITIE_SIRENE", &[0.0, 0.0, 1000.0], &[0.0; 3]);
		assert_eq!(v, 0);
		s.positioned(&mut v, "POLITIE_SIRENE", &[0.0, 0.0, 500.0], &[0.0; 3]);
		assert_eq!(s.source(v).unwrap().volume, 50);
		s.positioned(&mut v, "POLITIE_SIRENE", &[0.0, 0.0, 1000.0], &[0.0; 3]);
		assert_eq!(v, 0);
		assert!(s.sources.iter().all(|x| x.is_none()));
	}

	#[test]
	fn the_taunt_takes_its_turn_after_the_radio() {
		let mut s = sounds(&["ARREST_1A,a.wav,0,100,0,0,COPS"]);
		s.taunts = Turns { names: vec!["CPA00_00".into(), "CPA00_01".into()], at: 15 };
		s.request([Line::Sample("ARREST_1A".to_string(), true)]);
		// Lost while the radio is busy.
		s.taunt();
		assert_eq!(s.radio.len(), 1);
		s.update();
		s.update();
		s.taunt();
		s.update();
		// (15 + 1) % 2, and nothing is turned down for it.
		assert_eq!(s.source(s.speaking).unwrap().name, "CPA00_00");
		assert!(!s.ducked);
		s.update();
		s.taunt();
		s.update();
		assert_eq!(s.source(s.speaking).unwrap().name, "CPA00_01");
	}

	#[test]
	fn the_taunts_are_the_cars_on_the_disc() {
		let dir = crate::res::archive::test_data();
		if !std::path::Path::new(&dir).is_dir() {
			return;
		}
		let mut rcs = NamedArchive::default();
		assert!(rcs.open(&dir, "rcs"));
		let mut s = RaceSound::default();
		s.load(&dir, &Rc::new(rcs), 0);
		// From 00 to the first gap; car 4 has none from 00, and car 3 is not loaded
		// with two opponents.
		for (car, opponents, n) in [(0, 4, 5), (1, 4, 2), (2, 4, 1), (3, 4, 6), (4, 4, 0), (3, 2, 0)] {
			s.load_taunts(car, opponents, 0);
			assert_eq!((car, s.taunts.names.len()), (car, n));
		}
		s.load_taunts(0, 4, 0);
		assert!(s.sample("CPA00_00").is_some());
		assert_eq!(s.type_of("CPA00_00").group, Group::Cops);
	}

	#[test]
	fn communicator_samples_are_like_their_type() {
		let mut s = sounds(&["COMMUNICATOR_SOUND,x.wav,0,65,0,0,COPS"]);
		let n = s.communicator("honney1");
		let t = s.type_of(&n);
		assert_eq!((t.file.as_str(), t.volume, t.group), ("honney1.wav", 65, Group::Cops));
	}

	#[test]
	fn reads_the_sound_tables() {
		if !std::path::Path::new(&crate::res::archive::test_data()).is_dir() {
			return;
		}
		let mut rcs = NamedArchive::default();
		assert!(rcs.open(&crate::res::archive::test_data(), "rcs"));
		let mut s = RaceSound::default();
		s.load(&crate::res::archive::test_data(), &Rc::new(rcs), 0);
		assert!(!s.types.is_empty());
		assert!(!s.tunes.is_empty());
		assert!(!s.layers.is_empty());
		assert!(s.sample(&s.layers[0].0.clone()).is_some());
		assert!(s.sample("no_such_sample").is_none());
		assert!(s.cache.contains_key("no_such_sample"));
	}

	/// car_snd.ini's Car0, two gears of it.
	fn engine_table() -> RaceSound {
		let mut ini = IniFile::default();
		for (k, v) in [
			("NrGears", "2"),
			("GearA", "rpm"),
			("GearA0", "0,42,86,88"),
			("GearA1", "-10,30,50,90"),
			("Cylinders", "c1"),
			("Cyl0", "300,180,83,60"),
			("Cyl1", "200,100,70,50"),
			("MaxSpeedGear0", "25"),
			("MaxSpeedGear1", "45"),
		] {
			ini.set("Car0", k, v);
		}
		let mut s = sounds(&["rpm,a.wav,0,100,0,0,CARS", "c1,b.wav,0,100,0,0,CARS"]);
		s.load_engine(&ini, "Car0");
		s.started = true;
		s
	}

	#[test]
	fn the_engine_over_a_sweep() {
		let mut s = engine_table();
		let mut car = Car::default();
		// km/h, then the layer's pitch and volume: between the gear's ends by the way
		// through it, rounded towards zero.
		for (kmh, pitch, volume) in [
			(0, 0, 86),
			(10, 16, 86),
			(25, 42, 88),
			(26, -8, 52),
			(35, 10, 70),
			(45, 30, 90),
			(90, 30, 90),
			(-20, 0, 86),
		] {
			car.vel = [0.0, 0.0, (kmh as f32 + 0.5f32.copysign(kmh as f32)) / 3.6];
			s.engine(&car, 0.0);
			let v = s.source(s.layer_voices[0]).unwrap();
			assert_eq!((kmh, v.pitch, v.volume), (kmh, pitch, volume));
		}
	}

	#[test]
	fn the_cylinders_pop_in_their_time() {
		let mut s = engine_table();
		let car = Car::default();
		// Standing, the next pop is due 300 ms after the last, at volume 83.
		s.engine(&car, 0.299);
		assert!(!s.statics.contains_key("c1"));
		s.engine(&car, 0.301);
		assert_eq!(s.source(s.statics["c1"]).unwrap().volume, 83);
		assert_eq!(s.pops.last, 0.301);
		s.engine(&car, 0.6);
		assert_eq!(s.pops.last, 0.301);
		s.engine(&car, 0.602);
		assert_eq!(s.pops.last, 0.602);
	}

	#[test]
	fn a_siren_passing_by() {
		let mut s = sounds(&["POLITIE_SIRENE,s.wav,0,100,100,20,SFX"]);
		s.listen(&[0.0; 3], &[0.0, 0.0, 1.0]);
		let mut v = 0;
		// 10 m ahead, going right at 34 m/s: x in game units, the volume, the pan in
		// millibels, the pitch.
		for (x, volume, mb, pitch) in [
			(-300.0_f32, 69, 7895, 1),
			(-100.0, 86, 2595, 1),
			(0.0, 90, 100, 0),
			(100.0, 86, 2595, -1),
			(300.0, 69, 7895, -1),
		] {
			s.positioned(&mut v, "POLITIE_SIRENE", &[x, 0.0, 100.0], &[34.0, 0.0, 0.0]);
			let src = s.source(v).unwrap();
			let side = x / f32::hypot(x, 100.0);
			assert_eq!((x, src.volume, src.pitch), (x, volume, pitch));
			assert_eq!(src.pan, mixer_pan(if x < 0.0 { -mb } else { mb }), "{x} {side}");
		}
		// Head on at 34 m/s: a tenth of the speed of sound, of the type's 20 percent.
		assert_eq!(doppler(&[1.0, 0.0, 0.0], &[-34.0, 0.0, 0.0], &[0.0; 3], 20), 2);
		assert_eq!(doppler(&[1.0, 0.0, 0.0], &[34.0, 0.0, 0.0], &[0.0; 3], 20), -2);
	}

	#[test]
	fn every_sample_the_race_asks_for_is_there() {
		let dir = crate::res::archive::test_data();
		if !std::path::Path::new(&dir).is_dir() {
			return;
		}
		let mut rcs = NamedArchive::default();
		assert!(rcs.open(&dir, "rcs"));
		let mut s = RaceSound::default();
		s.load(&dir, &Rc::new(rcs), 0);
		let mut names: Vec<String> = [
			"ARREST_1A",
			"ARREST_1B",
			"ARREST_2A",
			"ARREST_3A",
			"ARREST_3B",
			"CHECKPOINT",
			"COMMUNICATOR_SOUND",
			"FINISH_JUICHEN",
			"FLITS",
			"HORN2",
			"POLITIE_SIRENE",
			"SCHUUR",
			"SLIP",
			"START_ENGINES",
			"TIME_TICK",
			"TOETER",
			"TURBO",
		]
		.map(String::from)
		.to_vec();
		let mut car = IniFile::default();
		assert!(car.load(&find_file_ci(&dir, "car_snd.ini")));
		let mut sets = 0;
		for n in 0..32 {
			let sec = format!("Car{n}");
			if car.get_int(&sec, "NrGears", 0) == 0 {
				continue;
			}
			sets += 1;
			let mut e = RaceSound::default();
			e.load_engine(&car, &sec);
			// The sets from 7 on have only a Start; 3, 5 and 6 have no pops.
			assert!(n != 0 || (e.layers.len() == 3 && e.pops.names.len() == 8), "{sec}");
			names.extend(e.layers.into_iter().map(|l| l.0));
			names.extend(e.pops.names);
			names.push(e.start_name);
		}
		assert!(sets > 0);
		names.extend(s.tunes.clone());
		let missing: Vec<&String> = names.iter().filter(|n| !n.is_empty() && s.sample(n).is_none()).collect();
		assert!(missing.is_empty(), "no sample for {missing:?}");
		// The objects that sound do so as sound.ini's type by number.
		for stage in 0..9 {
			let mut t = crate::game::track::Track::default();
			assert_eq!(t.load(&dir, stage, 0), "");
			for o in t.objects.iter().filter(|o| o.r#type == 1) {
				let n = format!("#{}", o.flags);
				assert!(s.numbers.contains_key(&n) && s.sample(&n).is_some(), "stage {stage}: {n}");
			}
		}
		let unheard: Vec<String> =
			s.types.keys().cloned().collect::<Vec<_>>().into_iter().filter(|n| s.sample(n).is_none()).collect();
		eprintln!("sound.ini types without a sample: {unheard:?}");
	}
}
