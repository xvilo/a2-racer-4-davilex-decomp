//! The communicator (Ovl_Communicator.cpp, communi.ini): the panel at the bottom left where
//! the characters talk, each message with its portrait, title, up to four lines of text
//! and a voice.
//!
//!   [GENERAL]     initwaittime: seconds before the first message; chars_per_line;
//!                 moveaway: the panel stays off screen while there is nothing to say,
//!                 leaving moveawaytime seconds after the last message
//!   [SAMPLES]     n = the voices' samples (<name>.wav)
//!   [CATEGORIES]  n = the events the game posts ("~knock_out" posts a random message of
//!                 that category)
//!   [SYSTEM]      n = name, sample, event: copalert (event 1: the red lamp), goleft,
//!                 goright, gofork, gozigzag (events 2-5: the direction arrows), newmessage
//!                 (event 6: the beep before a message)
//!   [PLAYERS]     the characters; each has a section [<NAME>]: priority, title,
//!                 ovl_photo (the portrait element), and n = id, [categories], priority
//!                 (0 highest; 100: a tip, cut short by anything under 100), sample,
//!                 event, show time (s), life time (s: how long it may wait), text ('@' is
//!                 a comma, '#' a new line)
//!
//! Up to ten messages wait: by the character's priority, then the message's, then the
//! shortest life time (FUN_00489ec0, FUN_0049d720); a message posted again only gets its
//! life time renewed.

use crate::audio::race_sound::RaceSound;
use crate::res::archive::find_file_ci;
use crate::xvga::inifile::{IniFile, atof, atoi, split_fields};

fn trim(s: &str) -> String {
	s.trim_matches(|c| c == ' ' || c == '\t').to_string()
}

fn upper(s: &str) -> String {
	s.to_ascii_uppercase()
}

#[derive(Clone)]
struct Message {
	id: String,
	who: i32,
	categories: Vec<i32>,
	priority: i32,
	sample: i32,
	event: i32,
	show: f32,
	life: f32,
	text: String,
}

impl Default for Message {
	fn default() -> Self {
		Message {
			id: String::new(),
			who: 0,
			categories: Vec::new(),
			priority: 0,
			sample: -1,
			event: 0,
			show: 10.0,
			life: 10.0,
			text: String::new(),
		}
	}
}

#[derive(Clone)]
struct Character {
	name: String,
	title: String,
	photo: String,
	priority: i32,
}

impl Default for Character {
	fn default() -> Self {
		Character { name: String::new(), title: String::new(), photo: String::new(), priority: 4 }
	}
}

#[derive(Clone, Copy)]
struct Waiting {
	msg: i32,
	until: f32,
	owner: i32,
}

/// Where the panel is (FUN_0048a010's states 0x1000001/3, 2, 0x1000002, 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
	In,
	On,
	Out,
	Away,
}

/// FUN_0048ee50 and FUN_0048a010: 1.2 s in, 3 s out.
pub const SLIDE_IN: f32 = 1.2;
const SLIDE_OUT: f32 = 3.0;

/// The slides' easing (FUN_0049cc40): a quarter sine over their duration.
pub fn ease(t: f32) -> f32 {
	(t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).sin()
}

#[derive(Clone)]
struct System {
	name: String,
	sample: i32,
	event: i32,
}

pub struct Communicator {
	/// 0 on screen .. 1 moved away
	pub slide: f32,
	pub photo: String,
	pub title: String,
	pub lines: Vec<String>,
	pub owner: i32,
	/// The red lamp's blinking (cop alert, 0..100) and its state now.
	pub alert: i32,
	pub alert_lit: bool,
	/// A direction arrow (2 left, 3 right, 4 both, 5 zigzag; 0 none) and until when.
	pub arrow: i32,
	pub arrow_until: f32,

	samples: Vec<String>,
	categories: Vec<String>,
	systems: Vec<System>,
	chars: Vec<Character>,
	messages: Vec<Message>,
	queue: Vec<Waiting>,
	panel: Panel,
	panel_time: f32,
	move_away: bool,
	away_wait: f32,
	away_at: Option<f32>,
	init_wait: f32,
	per_line: i32,
	current: i32,
	current_until: f32,
	voiced: bool,
	alert_tick: f32,
	alert_next: f32,
	alert_sample: i32,
	alert_voice: i32,
	rnd: u32,
	/// The road triggers that speak only once (bytes 0x5a384c..0x5a3850): 63, 65..68.
	said: [bool; 69],
	/// The events posted since the last update: event, its sample, when.
	pending: Vec<(i32, i32, f32)>,
}

impl Default for Communicator {
	fn default() -> Self {
		Communicator {
			slide: 1.0,
			photo: String::new(),
			title: String::new(),
			lines: Vec::new(),
			owner: -1,
			alert: 0,
			alert_lit: false,
			arrow: 0,
			arrow_until: 0.0,
			samples: Vec::new(),
			categories: Vec::new(),
			systems: Vec::new(),
			chars: Vec::new(),
			messages: Vec::new(),
			queue: Vec::new(),
			panel: Panel::In,
			panel_time: 0.0,
			move_away: false,
			away_wait: 0.0,
			away_at: None,
			init_wait: 5.0,
			per_line: 20,
			current: -1,
			current_until: 0.0,
			voiced: false,
			alert_tick: 0.0,
			alert_next: 0.0,
			alert_sample: -1,
			alert_voice: 0,
			rnd: 4321,
			said: [false; 69],
			pending: Vec::new(),
		}
	}
}

impl Communicator {
	pub fn load(&mut self, dir: &str) -> bool {
		let mut ini = IniFile::default();
		let path = find_file_ci(dir, "communi.ini");
		if path.is_empty() || !ini.load(&path) {
			return false;
		}
		self.init_wait = ini.get_int("GENERAL", "initwaittime", 5) as f32;
		self.per_line = ini.get_int("GENERAL", "chars_per_line", 20).clamp(1, 100);
		self.move_away = ini.get_bool("GENERAL", "moveaway", false);
		self.away_wait = ini.get_int("GENERAL", "moveawaytime", 0) as f32;
		self.panel = if self.move_away { Panel::Away } else { Panel::In };
		let mut i = 0;
		while ini.has("SAMPLES", &i.to_string()) {
			self.samples.push(ini.get("SAMPLES", &i.to_string()));
			i += 1;
		}
		let mut i = 0;
		while ini.has("CATEGORIES", &i.to_string()) {
			self.categories.push(upper(&ini.get("CATEGORIES", &i.to_string())));
			i += 1;
		}
		let mut i = 0;
		while ini.has("SYSTEM", &i.to_string()) {
			let f = split_fields(&ini.get("SYSTEM", &i.to_string()), ',');
			if f.len() >= 3 {
				self.systems.push(System { name: upper(&f[0]), sample: atoi(&f[1]), event: atoi(&f[2]) });
			}
			i += 1;
		}
		let mut i = 0;
		while ini.has("PLAYERS", &i.to_string()) {
			let f = split_fields(&ini.get("PLAYERS", &i.to_string()), ',');
			i += 1;
			if f.is_empty() {
				continue;
			}
			let mut c = Character { name: upper(&f[0]), ..Default::default() };
			c.title = ini.get(&c.name, "title");
			c.photo = ini.get(&c.name, "ovl_photo");
			c.priority = ini.get_int(&c.name, "priority", 4);
			let who = self.chars.len() as i32;
			self.chars.push(c.clone());
			let mut k = 0;
			while ini.has(&c.name, &k.to_string()) {
				let line = ini.get(&c.name, &k.to_string());
				k += 1;
				// id, [a,b], priority, sample, event, show, life, text: the text may hold
				// anything after the seventh comma outside the brackets.
				let (Some(lb), Some(rb)) = (line.find('['), line.find(']')) else { continue };
				if rb < lb {
					continue;
				}
				let mut m = Message { who, ..Default::default() };
				m.id = upper(&trim(&line[..line.find(',').unwrap_or(line.len())]));
				for cat in split_fields(&line[lb + 1..rb], ',') {
					if !cat.is_empty() {
						m.categories.push(atoi(&cat));
					}
				}
				let rest = split_fields(&line[rb + 1..], ',');
				// rest[0] is empty (the comma after the brackets).
				if rest.len() < 7 {
					continue;
				}
				m.priority = atoi(&rest[1]);
				m.sample = atoi(&rest[2]);
				m.event = atoi(&rest[3]);
				m.show = atof(&rest[4]) as f32;
				m.life = atof(&rest[5]) as f32;
				for (t, r) in rest.iter().enumerate().skip(6) {
					if t > 6 {
						m.text.push(',');
					}
					m.text += r;
				}
				m.text = trim(&m.text);
				self.messages.push(m);
			}
		}
		!self.messages.is_empty()
	}

	fn wrap(&self, text: &str) -> Vec<String> {
		let mut out: Vec<String> = Vec::new();
		let mut word = String::new();
		let mut line = String::new();
		let per_line = self.per_line;
		fn flush_line(out: &mut Vec<String>, line: &mut String) {
			if !line.is_empty() {
				out.push(line.clone());
			}
			line.clear();
		}
		let add_word = |out: &mut Vec<String>, line: &mut String, word: &mut String| {
			if word.is_empty() {
				return;
			}
			if !line.is_empty() && (line.chars().count() + 1 + word.chars().count()) as i32 > per_line {
				flush_line(out, line);
			}
			if !line.is_empty() {
				line.push(' ');
			}
			line.push_str(word);
			word.clear();
		};
		for mut c in text.chars() {
			if c == '@' {
				c = ',';
			}
			if c == '#' {
				add_word(&mut out, &mut line, &mut word);
				flush_line(&mut out, &mut line);
			} else if c == ' ' {
				add_word(&mut out, &mut line, &mut word);
			} else {
				word.push(c);
			}
		}
		add_word(&mut out, &mut line, &mut word);
		flush_line(&mut out, &mut line);
		out.truncate(4);
		out
	}

	/// FUN_0049d720: whether message a goes before b, equal ones included.
	fn goes_first(&self, a: i32, b: i32) -> bool {
		let key = |i: i32| {
			let m = &self.messages[i as usize];
			(self.chars[m.who as usize].priority, m.priority, m.life)
		};
		key(a) <= key(b)
	}

	/// FUN_00489ec0.
	fn enqueue(&mut self, msg: i32, now: f32, who: i32) {
		if self.queue.len() >= 10 {
			return;
		}
		let until = now + self.messages[msg as usize].life;
		let mut at = self.queue.len();
		for i in 0..self.queue.len() {
			if self.queue[i].msg == msg && self.queue[i].owner == who {
				self.queue[i].until = until;
				return;
			}
			if self.goes_first(msg, self.queue[i].msg) {
				at = i;
				break;
			}
		}
		self.queue.insert(at, Waiting { msg, until, owner: who });
	}

	pub fn seed(&mut self, luck: u32) {
		self.rnd ^= luck;
	}

	fn random(&mut self, n: usize) -> usize {
		self.rnd = self.rnd.wrapping_mul(1103515245).wrapping_add(12345);
		(self.rnd >> 16) as usize % n
	}

	/// The road's triggers 58..68 as the player reaches them (the functions of the table at
	/// 0x5a3ab8); place: the player's, 1 based.
	pub fn passed(&mut self, trigger: i32, place: i32, now: f32) {
		let once = match trigger {
			// 0x455e90, 0x456390, 0x456470, 0x455cc0, 0x455da0
			63 | 65..=68 => true,
			_ => false,
		};
		if once && std::mem::replace(&mut self.said[trigger as usize], true) {
			return;
		}
		let name = match trigger {
			58 => "SYSTEM_goleft",
			59 => "SYSTEM_goright",
			60 => "SYSTEM_gofork",
			61 => "SYSTEM_gozigzag",
			// FUN_00456050: nothing to say behind the fifth place.
			62 if (1..=5).contains(&place) => &format!("~game_position_{place:02}"),
			63 => "~call_for_backup",
			64 => "~go_for_it",
			65 => "~junction_ahead_left",
			66 => "~junction_ahead_right",
			67 => "~challenge_at_start",
			68 => "~challenge_at_finish",
			_ => return,
		};
		self.post(name, -1, now);
	}

	/// "~category" or a message's id; owner: the racer it is about (its car's damage shows
	/// on the panel), or -1. now: the race clock, s.
	pub fn post(&mut self, name: &str, who: i32, now: f32) {
		if self.messages.is_empty() || name.is_empty() {
			return;
		}
		if let Some(cat) = name.strip_prefix('~') {
			let cat = upper(cat);
			let Some(ci) = self.categories.iter().position(|c| *c == cat) else { return };
			let ci = ci as i32;
			let mut pick: Vec<i32> = Vec::new();
			for (i, m) in self.messages.iter().enumerate() {
				if m.categories.contains(&ci) {
					pick.push(i as i32);
				}
			}
			if pick.is_empty() {
				return;
			}
			let k = self.random(pick.len());
			self.enqueue(pick[k], now, who);
			// FUN_0048a910 (0x48aa90) takes the event not from the message picked but from
			// the one numbered like the category, the system ones counted first: the first
			// six categories light the lamp, the arrows and the beep.
			let at = ci as usize;
			let event = match self.systems.get(at) {
				Some(s) => Some((s.event, s.sample)),
				None => self.messages.get(at - self.systems.len()).map(|m| (m.event, m.sample)),
			};
			self.pending.extend(event.map(|(event, sample)| (event, sample, now)));
			return;
		}
		let id = upper(name);
		if let Some(sys) = id.strip_prefix("SYSTEM_") {
			for s in self.systems.iter().filter(|s| s.name == sys) {
				self.pending.push((s.event, s.sample, now));
			}
			return;
		}
		if let Some(i) = self.messages.iter().position(|m| m.id == id) {
			self.enqueue(i as i32, now, who);
			// Its event comes with the posting, not with the showing (FUN_0048a910).
			self.pending.push((self.messages[i].event, self.messages[i].sample, now));
		}
	}

	/// The arrows' and the messages' samples go through the radio.
	fn play(&self, sample: i32, sound: &mut RaceSound) {
		if let Some(s) = self.samples.get(sample as usize) {
			sound.say(s);
		}
	}

	/// FUN_004899a0.
	fn event(&mut self, ev: i32, sample: i32, now: f32, sound: &mut RaceSound) {
		match ev {
			1 => {
				self.alert = (self.alert + 10).min(100);
				self.alert_sample = sample;
			}
			2..=5 => {
				// FUN_00489b70: the arrow for 6 s.
				self.arrow = ev;
				self.arrow_until = now + 6.0;
				self.play(sample, sound);
			}
			6 => {
				if let Some(s) = self.samples.get(sample as usize) {
					let name = sound.communicator(s);
					sound.effect(&name);
				}
			}
			_ => {}
		}
	}

	/// FUN_00489d30: the cop alert lamp, lit at once and changing every 0.5 s, weakening by
	/// 7 a frame (at some 30 frames a second), its sample looping meanwhile.
	fn alert_lamp(&mut self, now: f32, dt: f32, sound: &mut RaceSound) {
		if self.alert <= 0 {
			self.alert = 0;
			self.alert_lit = false;
			self.alert_tick = 0.0;
			if self.alert_voice != 0 {
				sound.stop_voice(self.alert_voice);
				self.alert_voice = 0;
			}
			return;
		}
		if self.alert_voice == 0 && self.alert_sample >= 0 && (self.alert_sample as usize) < self.samples.len() {
			let name = sound.communicator(&self.samples[self.alert_sample as usize]);
			self.alert_voice = sound.r#loop(&name);
		}
		if self.alert_next <= now {
			self.alert_next = now + 0.5;
			self.alert_lit = !self.alert_lit;
		}
		self.alert_tick += dt * 30.0;
		while self.alert_tick >= 1.0 {
			self.alert -= 7;
			self.alert_tick -= 1.0;
		}
	}

	/// Driving the wrong way takes the direction arrow off (FUN_00489c10).
	pub fn wrong_way(&mut self) {
		self.arrow = 0;
	}

	/// The speaker's car's health shows once the panel is in place, and not for Honey and
	/// Shadow (FUN_0048a230).
	pub fn shows_health(&self) -> bool {
		self.owner >= 0 && self.panel == Panel::On && self.current >= 0 && {
			let name = &self.chars[self.messages[self.current as usize].who as usize].name;
			name != "HONNEY" && name != "SHADOW"
		}
	}

	fn move_panel(&mut self, dt: f32) {
		self.panel_time += dt;
		self.slide = match self.panel {
			Panel::In => 1.0 - ease(self.panel_time / SLIDE_IN),
			Panel::On => 0.0,
			Panel::Out => ease(self.panel_time / SLIDE_OUT),
			Panel::Away => 1.0,
		};
		if self.panel == Panel::In && self.panel_time >= SLIDE_IN {
			self.panel = Panel::On;
		} else if self.panel == Panel::Out && self.panel_time >= SLIDE_OUT {
			self.panel = Panel::Away;
		}
	}

	/// FUN_0048a010: the next message and its owner, moving the panel for it (moveaway), or
	/// away when there has been none for moveawaytime. A panel that never moves shows the
	/// tips (priority over 99) while nothing else waits.
	fn next(&mut self, now: f32) -> Option<(i32, i32)> {
		if !self.queue.is_empty() {
			self.away_at = None;
			if self.move_away && self.panel == Panel::Away {
				self.panel = Panel::In;
				self.panel_time = 0.0;
			}
			let w = self.queue.remove(0);
			return Some((w.msg, w.owner));
		}
		if !self.move_away {
			let tips: Vec<i32> =
				(0..self.messages.len() as i32).filter(|&i| self.messages[i as usize].priority > 99).collect();
			if tips.is_empty() {
				return None;
			}
			return Some((tips[self.random(tips.len())], -1));
		}
		if self.panel == Panel::On {
			let at = *self.away_at.get_or_insert(now + self.away_wait);
			if at <= now {
				self.away_at = None;
				self.panel = Panel::Out;
				self.panel_time = 0.0;
			}
		}
		None
	}

	pub fn update(&mut self, now: f32, dt: f32, sound: &mut RaceSound) {
		for (event, sample, at) in std::mem::take(&mut self.pending) {
			self.event(event, sample, at, sound);
		}
		if self.arrow != 0 && now >= self.arrow_until {
			self.arrow = 0;
		}
		self.alert_lamp(now, dt, sound);
		self.move_panel(dt);
		self.queue.retain(|w| w.until > now);
		// A tip gives way to anything more important.
		if self.current >= 0
			&& self.messages[self.current as usize].priority == 100
			&& self.queue.first().is_some_and(|w| self.messages[w.msg as usize].priority < 100)
		{
			self.current_until = now;
		}
		if now >= self.init_wait && (self.current < 0 || now >= self.current_until) {
			self.photo.clear();
			self.lines.clear();
			match self.next(now) {
				None => {
					self.current = -1;
					self.owner = -1;
				}
				Some((msg, owner)) => {
					self.current = msg;
					self.owner = owner;
					let m = &self.messages[msg as usize];
					self.title = self.chars[m.who as usize].title.clone();
					self.lines = self.wrap(&m.text);
					self.current_until = now + m.show;
					self.voiced = false;
				}
			}
		}
		if self.current >= 0 && self.panel == Panel::On && !self.voiced {
			let m = &self.messages[self.current as usize];
			let (event, sample) = (m.event, m.sample);
			self.photo = self.chars[m.who as usize].photo.clone();
			if event == 0 {
				self.post("SYSTEM_NEWMESSAGE", -1, now);
			}
			self.play(sample, sound);
			self.voiced = true;
		}
	}
}

/// FUN_0041eeb0 (0x41ef2b): the supercop lights the cop alert lamp, every frame and in
/// whatever state, while at most 6 chunks from its target; n: the road's chunks.
pub fn supercop_near(target: i32, cop: i32, n: i32) -> bool {
	let d = (target - cop).rem_euclid(n);
	d.min(n - d) <= 6
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn loads_communi_ini() {
		if !std::path::Path::new(&crate::res::archive::test_data()).exists() {
			return;
		}
		let mut c = Communicator::default();
		assert!(c.load(&crate::res::archive::test_data()));
		assert!(!c.chars.is_empty() && !c.categories.is_empty());
		assert!(c.move_away && c.panel == Panel::Away);
		for m in &c.messages {
			assert!(c.wrap(&m.text).len() <= 4);
		}
	}

	/// Two characters: 0 of priority 1, 1 of priority 2; messages: id, character, priority,
	/// life time.
	fn talk(messages: &[(&str, i32, i32, f32)]) -> Communicator {
		let mut c = Communicator { init_wait: 0.0, ..Default::default() };
		for priority in [1, 2] {
			c.chars.push(Character {
				name: format!("C{priority}"),
				photo: "PH".into(),
				priority,
				..Default::default()
			});
		}
		for &(id, who, priority, life) in messages {
			c.messages.push(Message { id: id.into(), who, priority, life, show: 2.0, ..Default::default() });
		}
		c
	}

	fn waiting(c: &Communicator) -> Vec<&str> {
		c.queue.iter().map(|w| c.messages[w.msg as usize].id.as_str()).collect()
	}

	#[test]
	fn the_queue_goes_by_character_then_message_then_life() {
		let mut c =
			talk(&[("A", 1, 0, 9.0), ("B", 0, 50, 9.0), ("C", 0, 50, 5.0), ("D", 0, 50, 9.0), ("E", 0, 2, 9.0)]);
		for id in ["A", "B", "C", "D", "E"] {
			c.post(id, -1, 0.0);
		}
		// D equals B: the later one goes in front.
		assert_eq!(waiting(&c), ["E", "C", "D", "B", "A"]);
		c.post("E", -1, 3.0);
		assert_eq!(c.queue.len(), 5);
		assert_eq!(c.queue[0].until, 12.0);
	}

	#[test]
	fn a_tip_of_priority_100_gives_way() {
		let mut s = RaceSound::default();
		let mut c = talk(&[("TIP", 0, 100, 9.0), ("NEWS", 1, 5, 9.0)]);
		c.post("TIP", -1, 0.0);
		c.update(0.0, 0.1, &mut s);
		assert_eq!(c.current, 0);
		c.post("NEWS", -1, 0.1);
		c.update(0.1, 0.1, &mut s);
		assert_eq!(c.current, 1);
	}

	#[test]
	fn the_panel_comes_for_a_message_and_leaves() {
		let mut s = RaceSound::default();
		let mut c = talk(&[("NEWS", 0, 5, 9.0)]);
		c.move_away = true;
		c.panel = Panel::Away;
		c.post("NEWS", 3, 0.0);
		let mut on = Vec::new();
		for i in 0..80 {
			c.update(i as f32 * 0.1, 0.1, &mut s);
			on.push((c.panel, c.shows_health(), c.photo.is_empty()));
		}
		assert_eq!(on[0], (Panel::In, false, true));
		assert_eq!(on[15], (Panel::On, true, false));
		assert_eq!(on[25], (Panel::Out, false, true));
		assert_eq!(on[79].0, Panel::Away);
		assert_eq!(c.slide, 1.0);
	}

	#[test]
	fn some_triggers_speak_once() {
		let mut c = talk(&[]);
		c.categories = ["GAME_POSITION_05", "CALL_FOR_BACKUP", "GO_FOR_IT"].iter().map(|s| s.to_string()).collect();
		for (i, id) in ["P", "B", "G"].iter().enumerate() {
			c.messages.push(Message {
				id: id.to_string(),
				categories: vec![i as i32],
				life: 9.0,
				..Default::default()
			});
		}
		c.passed(62, 6, 0.0);
		assert!(c.queue.is_empty());
		c.passed(62, 5, 0.0);
		c.passed(63, 1, 0.0);
		c.passed(64, 1, 0.0);
		assert_eq!(c.queue.len(), 3);
		c.queue.clear();
		c.passed(63, 1, 1.0);
		assert!(c.queue.is_empty());
		c.passed(64, 1, 1.0);
		assert_eq!(waiting(&c), ["G"]);
	}

	#[test]
	fn a_category_raises_the_event_numbered_like_it() {
		let mut s = RaceSound::default();
		let mut c = talk(&[]);
		c.init_wait = 100.0;
		c.systems.push(System { name: "COPALERT".into(), sample: -1, event: 1 });
		c.categories = vec!["FIRST".into(), "SECOND".into()];
		c.messages.push(Message { id: "M".into(), categories: vec![0, 1], event: 2, life: 9.0, ..Default::default() });
		c.post("~second", -1, 0.0);
		c.update(0.0, 0.01, &mut s);
		assert_eq!((c.arrow, c.alert), (2, 0));
		c.post("~first", -1, 0.0);
		c.update(0.0, 0.01, &mut s);
		assert_eq!(c.alert, 10);
	}

	#[test]
	fn the_supercop_is_near_within_six_chunks() {
		assert!(supercop_near(10, 4, 100) && supercop_near(2, 96, 100) && supercop_near(96, 2, 100));
		assert!(!supercop_near(10, 3, 100) && !supercop_near(3, 96, 100));
	}

	#[test]
	fn events_come_with_the_posting() {
		let mut s = RaceSound::default();
		let mut c = talk(&[]);
		c.messages.push(Message { id: "LEFT".into(), event: 2, ..Default::default() });
		c.systems.push(System { name: "COPALERT".into(), sample: -1, event: 1 });
		c.init_wait = 100.0;
		c.post("LEFT", -1, 0.0);
		c.post("SYSTEM_copalert", -1, 0.0);
		c.update(0.0, 0.01, &mut s);
		assert_eq!((c.current, c.arrow, c.alert, c.alert_lit), (-1, 2, 10, true));
		c.update(5.9, 0.1, &mut s);
		assert_eq!((c.arrow, c.alert_lit), (2, false));
		c.update(6.0, 0.1, &mut s);
		assert_eq!(c.arrow, 0);
	}
}
