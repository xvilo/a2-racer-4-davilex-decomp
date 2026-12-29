//! The menu's screens as the original builds them: a form from Menu.exe's DFM, its labels'
//! texts, fonts and places as MenuCaps.ini sets them, and its GDI buttons (TGDIButton,
//! TGDIRadioButton, TGDICheckBox) drawn from MenuRcs with the graphics their definitions
//! name: <prefix>_up/_hi (hovered)/_do (down)/_fo (focused)/_di (disabled).tga, and
//! <prefix>_re.bmp, the area that takes clicks. The screen's background is the form class
//! name's first eight letters after "Tfrm" (TfrmMainScreen -> mainscre.bmp).

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::menu::canvas::{Canvas, TrueType};
use crate::menu::delphi::DelphiProgram;
use crate::menu::dfm::{DfmObject, DfmValue, load_form};
use crate::platform::sys::{
	KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESCAPE, KEY_HOME, KEY_LEFT, KEY_PAGE_DOWN, KEY_PAGE_UP, KEY_RIGHT, KEY_SPACE,
	KEY_UP, SysInput, sys_ticks,
};
use crate::res::archive::{NamedArchive, read_file_ci};
use crate::res::image::{Image, decode_image, rgb};
use crate::xvga::inifile::IniFile;

fn lower(s: &str) -> String {
	s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// A Delphi TColor / COLORREF (0x00BBGGRR) as RGBA.
fn colorref(v: i64) -> u32 {
	rgb((v & 0xff) as u8, (v >> 8 & 0xff) as u8, (v >> 16 & 0xff) as u8)
}

/// strtoll(s, nullptr, 0): the leading integer in C's notation (0x.. hex, 0.. octal).
fn strtoll0(s: &str) -> i64 {
	let b = s.as_bytes();
	let mut i = 0;
	while i < b.len() && (b[i] == b' ' || (b'\t'..=b'\r').contains(&b[i])) {
		i += 1;
	}
	let mut neg = false;
	if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
		neg = b[i] == b'-';
		i += 1;
	}
	let mut base = 10;
	if i < b.len() && b[i] == b'0' {
		if i + 2 < b.len() && (b[i + 1] | 0x20) == b'x' && b[i + 2].is_ascii_hexdigit() {
			base = 16;
			i += 2;
		} else {
			base = 8;
		}
	}
	let mut v: i128 = 0;
	while i < b.len() {
		let d = match (b[i] as char).to_digit(base) {
			Some(d) => d as i128,
			None => break,
		};
		v = (v * base as i128 + d).min(i64::MAX as i128 + 1);
		i += 1;
	}
	let v = if neg { -v } else { v };
	v.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

#[derive(Default)]
pub struct MenuResources {
	pub prog: Option<Rc<DelphiProgram>>,
	pub rcs: Option<Rc<NamedArchive>>,
	pub caps: Option<Rc<IniFile>>,
	pub font: Option<Rc<TrueType>>,
	/// MenuData: the pictures kept beside the archive (SL_EXTERNAL)
	pub dir: String,
	pub cache: BTreeMap<String, Option<Rc<Image>>>,
}

impl MenuResources {
	/// A picture from MenuRcs or MenuData (name with extension); None if missing.
	pub fn image(&mut self, name: &str) -> Option<Rc<Image>> {
		let key = lower(name);
		if let Some(img) = self.cache.get(&key) {
			return img.clone();
		}
		let mut img = None;
		let bytes = self
			.rcs
			.as_ref()
			.and_then(|rcs| rcs.read(&key))
			.or_else(|| if !self.dir.is_empty() { read_file_ci(&self.dir, &key) } else { None });
		if let Some(bytes) = bytes {
			if let Some(mut decoded) = decode_image(&key, &bytes) {
				// BMPs have no alpha: opaque.
				if key.len() > 4 && key.ends_with(".bmp") {
					for p in &mut decoded.pixels {
						*p |= 0xff000000u32;
					}
				}
				img = Some(Rc::new(decoded));
			}
		}
		self.cache.insert(key, img.clone());
		img
	}
}

#[derive(Clone)]
pub struct Control {
	pub kind: i32,
	pub name: String,
	pub cls: String,
	pub x: i32,
	pub y: i32,
	pub w: i32,
	pub h: i32,
	pub visible: bool,
	pub enabled: bool,
	pub checked: bool,
	pub caption: String,
	pub font_px: f32,
	pub colour: u32,
	pub centre: bool,
	pub wrap: bool,
	/// a button's caption, set by the program, along its bottom
	pub show_caption: bool,
	/// ... or in its middle
	pub caption_middle: bool,
	pub definition: String,
	pub on_click: String,
	/// a TEdit's MaxLength (0: any)
	pub max_length: i32,
	/// a slider's position, 0..100
	pub value: i32,
	pub on_change: String,
	/// the panel it is in: radio buttons are one choice per panel
	pub group: String,
	/// the tab sheet it belongs to (-1: always shown)
	pub page: i32,
	/// a tab sheet's own index
	pub tab: i32,
	/// a combo box's items; `value` is the selection
	pub items: Vec<String>,
	/// a TEdit's Color
	pub back: u32,
	/// the button's state as last painted (FUN_00468dd4)
	pub state: i32,
	/// Cancel: Escape clicks it (TCustomGDIButton.CMDialogKey)
	pub cancel: bool,
	pub tab_stop: bool,
	/// its place in the form's tab order, -1 for what cannot have the focus
	pub tab_seq: i32,
	/// where the button's caption goes (CaptionRect: left, top, right, bottom), centred
	pub caption_rect: Option<(i32, i32, i32, i32)>,
	/// Graphics: up, hover, down, focus, disabled; and the click region.
	pub look: [Option<Rc<Image>>; 5],
	pub region: Option<Rc<Image>>,
	pub picture: Option<Rc<Image>>,
}

impl Control {
	pub const OTHER: i32 = 0;
	pub const IMAGE: i32 = 1;
	pub const LABEL: i32 = 2;
	pub const BUTTON: i32 = 3;
	pub const RADIO: i32 = 4;
	pub const CHECK: i32 = 5;
	pub const GRAPHIC: i32 = 6;
	pub const EDIT: i32 = 7;
	pub const SLIDER: i32 = 8;
	pub const TAB: i32 = 9;
	pub const COMBO: i32 = 10;
	pub const GROUP: i32 = 11;

	/// Button states, in the order FUN_00468dd4 tests them: disabled, down, hovered, focused.
	pub const UP: i32 = 0;
	pub const DOWN: i32 = 1;
	pub const FOCUSED: i32 = 2;
	pub const HOVERED: i32 = 3;
	pub const DISABLED: i32 = 4;

	/// The sound of its definition's OnButtonStateChange.
	pub fn sound(&self) -> FormSound {
		match self.definition.as_str() {
			// gdfRadioBtnButtonStateChange
			"gdfRadioBtn" | "gdfCheckBox" | "gdfBtnTour" | "gdfBtnQR" | "gdfBtnEasy" | "gdfBtnMedium"
			| "gdfBtnHard" | "gdfBigRadioBtnMain" | "gdfRadioBtnExit" => FormSound::Radio,
			// no handler
			"" | "gdfBtnAdvVideo" | "gdfBtnCtrlSettings" | "gdfBtnKey" | "gdfBtnDefault" => FormSound::None,
			// BtnStateChange, CombinedBtnStateChange
			_ => FormSound::Button,
		}
	}

	fn is_button(&self) -> bool {
		self.kind == Self::BUTTON || self.kind == Self::RADIO || self.kind == Self::CHECK
	}
}

/// The data module's sounds for a button going down.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FormSound {
	None,
	/// wavBtnDown
	Button,
	/// wavRadioBtn
	Radio,
}

impl Default for Control {
	fn default() -> Self {
		Self {
			kind: Self::OTHER,
			name: String::new(),
			cls: String::new(),
			x: 0,
			y: 0,
			w: 0,
			h: 0,
			visible: true,
			enabled: true,
			checked: false,
			caption: String::new(),
			font_px: 16.0,
			colour: 0xffffffff,
			centre: false,
			wrap: false,
			show_caption: false,
			caption_middle: false,
			definition: String::new(),
			on_click: String::new(),
			max_length: 0,
			value: 0,
			on_change: String::new(),
			group: String::new(),
			page: -1,
			tab: -1,
			items: Vec::new(),
			back: 0xffffffff,
			state: Self::UP,
			cancel: false,
			tab_stop: false,
			tab_seq: -1,
			caption_rect: None,
			look: Default::default(),
			region: None,
			picture: None,
		}
	}
}

/// Pictures the screen's code places itself (status indicators and the like).
#[derive(Clone)]
pub struct Extra {
	pub img: Option<Rc<Image>>,
	pub x: i32,
	pub y: i32,
}

pub struct Form {
	pub cls: String,
	pub background: Option<Rc<Image>>,
	pub controls: Vec<Control>,
	pub handlers: BTreeMap<String, Box<dyn FnMut()>>,
	pub extras: Vec<Extra>,
	pub closed: bool,
	/// A dialog (TfrmCoolDialog and its kind) is drawn centred over the screen behind
	/// it; (x, y) is its top left. Its controls' places are on the screen already.
	pub dialog: bool,
	pub x: i32,
	pub y: i32,
	pub w: i32,
	pub h: i32,
	/// the active tab sheet of a page control
	pub page: i32,

	hover: i32,
	pressed: i32,
	dragging: i32,
	/// where on the slider's needle the mouse holds it
	drag_at: i32,
	/// the slider whose track the mouse holds down, and when it steps again
	stepping: i32,
	step_next: u32,
	/// the control with the keyboard focus
	focus: i32,
	/// the DFM's ActiveControl
	active_control: String,
	/// it is the window on top: only its focus shows
	pub active: bool,
	/// the button sounds since the menu last played them
	pub sounds: Vec<FormSound>,
	no_text: String,
}

impl Default for Form {
	fn default() -> Self {
		Self {
			cls: String::new(),
			background: None,
			controls: Vec::new(),
			handlers: BTreeMap::new(),
			extras: Vec::new(),
			closed: false,
			dialog: false,
			x: 0,
			y: 0,
			w: 800,
			h: 600,
			page: 0,
			hover: -1,
			pressed: -1,
			dragging: -1,
			drag_at: 0,
			stepping: -1,
			step_next: 0,
			focus: -1,
			active_control: String::new(),
			active: true,
			sounds: Vec::new(),
			no_text: String::new(),
		}
	}
}

struct Placed<'a> {
	o: &'a DfmObject,
	ox: i32,
	oy: i32,
	group: String,
	/// the tab sheet it is on (-1: always)
	page: i32,
	tab: i32,
}

/// Every component with its place on the form: a panel's children are placed in it,
/// a tab sheet's children belong to that sheet.
fn walk<'a>(
	root: &DfmObject,
	o: &'a DfmObject,
	ox: i32,
	oy: i32,
	group: &str,
	page: i32,
	tabs: &mut i32,
	all: &mut Vec<Placed<'a>>,
) {
	let (mut my_page, mut my_tab) = (page, -1);
	if o.cls == "TTabSheet" {
		my_tab = *tabs;
		*tabs += 1;
		my_page = my_tab;
	}
	all.push(Placed { o, ox, oy, group: group.to_string(), page: my_page, tab: my_tab });
	let bx = !std::ptr::eq(o, root)
		&& (o.cls == "TPanel" || o.cls == "TGroupBox" || o.cls == "TPageControl" || o.cls == "TTabSheet");
	for c in &o.children {
		if bx {
			let g = if o.cls == "TTabSheet" { group } else { &o.name };
			// A sheet's client area starts below the tab strip.
			let strip = if o.cls == "TTabSheet" { 24 } else { 0 };
			walk(root, c, ox + o.get_int("Left", 0), oy + o.get_int("Top", 0) + strip, g, my_page, tabs, all);
		} else {
			walk(root, c, ox, oy, group, my_page, tabs, all);
		}
	}
}

/// The names of the components in tab order (TWinControl.GetTabOrderList): each parent's
/// children by TabOrder, each followed by its own.
fn tab_order(o: &DfmObject, out: &mut Vec<String>) {
	let mut c: Vec<&DfmObject> = o.children.iter().map(|c| &**c).collect();
	c.sort_by_key(|c| c.get_int("TabOrder", -1));
	for c in c {
		out.push(c.name.clone());
		tab_order(c, out);
	}
}

/// The definition a dialog's code gives a button (TfrmCoolDialog's constructor 0x488f2c;
/// TfrmUnlock, TfrmDoubleKeys and TfrmHighScoreDlg give theirs the single OK).
fn dialog_definition(klass: &str, button: &str) -> Option<&'static str> {
	match button {
		"btnOk1" => Some(match klass {
			"TfrmUnlock" | "TfrmDoubleKeys" | "TfrmHighScoreDlg" => "gdfBtnOkSingleDlg",
			_ => "gdfBtnOkDlg",
		}),
		"btnHelp" => Some("gdfBtnHelp"),
		"btnClose" => Some("gdfBtnCloseDlg"),
		_ => None,
	}
}

fn trace() -> bool {
	std::env::var("A2_MENU_TRACE").ok().is_some()
}

fn needle_width(c: &Control) -> i32 {
	c.look[0].as_ref().map_or(6, |t| t.width)
}

/// Where a slider's needle is on it (FUN_0046ac70).
fn needle(c: &Control) -> i32 {
	(c.w - needle_width(c)) * c.value.clamp(0, 100) / 100
}

fn on_needle(c: &Control, inp: &SysInput) -> bool {
	let (x, y) = (inp.mouse_x - c.x - needle(c), inp.mouse_y - c.y);
	let h = c.look[0].as_ref().map_or(c.h, |t| t.height);
	x >= 0 && x < needle_width(c) && y >= 0 && y < h
}

impl Form {
	/// Builds the form of class cls; button definitions get the graphic prefixes given
	/// (definition name -> prefix), as the forms' FormCreate code assigns them.
	pub fn load(&mut self, res: &mut MenuResources, klass: &str, prefixes: &BTreeMap<String, String>) -> bool {
		self.cls = klass.to_string();
		let prog = res.prog.clone().expect("MenuResources::prog");
		let Some(dfm) = load_form(&prog, klass) else {
			return false;
		};
		let short_name: String =
			lower(&klass.chars().skip(if klass.chars().count() > 4 { 4 } else { 0 }).collect::<String>())
				.chars()
				.take(8)
				.collect();
		// Dialogs (TfrmCoolDialog.virtual_0e4) name their picture the same way but take a
		// .tga, some a shared one, and take its size.
		let dialog_picture = match klass {
			"TfrmDeletePlayer" | "TfrmDoubleKeys" | "TfrmInternetDlg" => Some("popempty"),
			_ => None,
		};
		let picture = res.image(&format!("{}.tga", dialog_picture.unwrap_or(&short_name)));
		self.background = res.image(&format!("{short_name}.bmp"));
		// "btnNext.WrapperbtnNext": the window TGDIButton puts around itself.
		self.active_control = dfm.get_str("ActiveControl", "").split('.').next().unwrap_or("").to_string();
		let mut order = Vec::new();
		tab_order(&dfm, &mut order);
		let mut all = Vec::new();
		walk(&dfm, &dfm, 0, 0, "", -1, &mut 0, &mut all);
		let mut offset: Vec<(i32, i32)> = Vec::new();
		self.w = dfm.get_int("ClientWidth", dfm.get_int("Width", 800));
		self.h = dfm.get_int("ClientHeight", dfm.get_int("Height", 600));
		// Dialogs are the TfrmCoolDialog family (TBalloonForm's too); screens fill it.
		self.dialog = false;
		let mut k = klass.to_string();
		while !k.is_empty() && !self.dialog {
			self.dialog = k == "TfrmCoolDialog" || k == "TBalloonForm" || k == "TfrmDisplaySettings";
			k = prog.parent(&k);
		}
		if self.dialog {
			if let Some(picture) = &picture {
				self.w = picture.width;
				self.h = picture.height;
				self.background = Some(picture.clone());
			}
		}
		// TGameMenuScreen.FormCreate: a screen without a picture of its own shows this one.
		if !self.dialog && self.background.is_none() {
			self.background = res.image("currentc.bmp");
		}
		if self.dialog {
			self.x = (800 - self.w) / 2;
			self.y = (600 - self.h) / 2;
		}
		// Button definitions (TGDIButtonDefinition) of this form and of the data module.
		let defs = prefixes.clone();
		for p in &all {
			let o = p.o;
			let mut c =
				Control { group: p.group.clone(), name: o.name.clone(), cls: o.cls.clone(), ..Default::default() };
			if std::ptr::eq(o, &*dfm) {
				continue;
			}
			c.kind = match o.cls.as_str() {
				"TImage" => Control::IMAGE,
				"TLabel" | "TDaviLinkLabel" => Control::LABEL,
				"TGDIButton" | "TButton" => Control::BUTTON,
				"TGDIRadioButton" | "TRadioButton" => Control::RADIO,
				"TGDICheckBox" | "TCheckBox" => Control::CHECK,
				"TGDIGraphic" => Control::GRAPHIC,
				"TEdit" => Control::EDIT,
				"TDaviGraphicSlider" => Control::SLIDER,
				"TTabSheet" => Control::TAB,
				"TComboBox" => Control::COMBO,
				"TGroupBox" => Control::GROUP,
				"TPageControl" => Control::OTHER,
				_ => continue,
			};
			c.page = p.page;
			c.tab = p.tab;
			if c.kind == Control::COMBO
				&& let Some(items) = o.prop("Items")
				&& items.kind == DfmValue::LIST
			{
				c.items = items.list.iter().map(|v| v.s.clone()).collect();
			}
			c.x = o.get_int("Left", 0);
			c.y = o.get_int("Top", 0);
			c.w = o.get_int("Width", 0);
			c.h = o.get_int("Height", 0);
			c.visible = o.get_bool("Visible", true);
			c.enabled = o.get_bool("Enabled", true);
			c.checked = o.get_bool("Checked", false);
			c.caption = o.get_str("Caption", "");
			c.definition = o.get_str("Definition", "");
			// "Data.gdfBtnNext": a definition in the data module.
			if let Some(dot) = c.definition.rfind('.') {
				c.definition = c.definition[dot + 1..].to_string();
			}
			c.on_click = o.get_str("OnClick", "");
			c.cancel = o.get_bool("Cancel", false);
			c.tab_stop = o.get_bool("TabStop", c.kind == Control::EDIT || c.kind == Control::COMBO);
			if c.is_button() || c.kind == Control::EDIT || c.kind == Control::COMBO {
				c.tab_seq = order.iter().position(|n| *n == c.name).map_or(-1, |k| k as i32);
			}
			c.max_length = o.get_int("MaxLength", 0);
			c.on_change = o.get_str("OnChange", "");
			// A slider's track is a picture in its DFM (BackImage): the same as MenuRcs's
			// short and long ones; the thumb is the data module's defSlider (slider.bmp).
			if c.kind == Control::SLIDER {
				c.picture = res.image(if c.w > 150 { "slidelon.bmp" } else { "slidesho.bmp" });
				c.look[0] = res.image("slider.bmp");
			}
			if let Some(bc) = o.prop("Color") {
				if bc.kind == DfmValue::INT {
					c.back = colorref(bc.i);
				}
			}
			if c.kind == Control::EDIT {
				c.caption.clear();
				c.font_px = 14.0;
				c.colour = rgb(0, 0, 0);
			}
			let fh = o.get_int("Font.Height", -13);
			c.font_px = fh.abs() as f32;
			if let Some(fc) = o.prop("Font.Color") {
				c.colour = if fc.kind == DfmValue::INT { colorref(fc.i) } else { rgb(255, 255, 255) };
			}
			c.wrap = o.get_bool("WordWrap", false);
			c.centre = o.get_str("Alignment", "") == "taCenter";
			// Labels are given their text by the program: default to none. Labels named
			// lblAnc... only mark where the program puts things.
			if c.kind == Control::LABEL && (c.caption == c.name || c.name.starts_with("lblAnc")) {
				c.caption.clear();
			}
			self.controls.push(c);
			offset.push((p.ox, p.oy));
		}
		// MenuCaps.ini: [DEFAULT] then [<form class>] <control>.<property>.
		if let Some(ini) = res.caps.clone() {
			let cls = &self.cls;
			let def_colour = colorref(strtoll0(&ini.get_or("DEFAULT", "FontColor", "0x00ffffff")));
			let def_px = ini.get_int("DEFAULT", "FontSize", 12) as f32 * 96.0 / 72.0;
			for c in &mut self.controls {
				if c.kind == Control::LABEL {
					c.colour = def_colour;
					c.font_px = def_px;
				}
				let name = c.name.clone();
				let key = |p: &str| format!("{name}.{p}");
				if ini.has(cls, &key("Caption")) {
					c.caption = ini.get(cls, &key("Caption"));
				}
				if ini.has(cls, &key("Left")) {
					c.x = ini.get_int(cls, &key("Left"), 0);
				}
				if ini.has(cls, &key("Top")) {
					c.y = ini.get_int(cls, &key("Top"), 0);
				}
				if ini.has(cls, &key("FontSize")) {
					c.font_px = ini.get_int(cls, &key("FontSize"), 0) as f32 * 96.0 / 72.0;
				}
				if ini.has(cls, &key("FontColor")) {
					c.colour = colorref(strtoll0(&ini.get(cls, &key("FontColor"))));
				}
			}
		}
		// A dialog's OK, Help and close buttons without a definition get theirs in code.
		for c in &mut self.controls {
			if self.dialog
				&& c.definition.is_empty()
				&& let Some(d) = dialog_definition(klass, &c.name)
			{
				c.definition = d.to_string();
			}
		}
		for (i, c) in self.controls.iter_mut().enumerate() {
			c.x += self.x + offset[i].0;
			c.y += self.y + offset[i].1;
		}
		// Tab sheets: small headers side by side along the page control's top.
		{
			let mut tx = 0i32;
			for c in &mut self.controls {
				if c.kind == Control::TAB {
					c.x += tx;
					tx += 92;
					c.w = 88;
					c.h = 22;
				}
			}
		}
		const STATES: [&str; 5] = ["_up", "_hi", "_do", "_fo", "_di"];
		for c in &mut self.controls {
			let Some(p) = defs.get(&c.definition) else {
				continue;
			};
			for k in 0..5 {
				c.look[k] = res.image(&format!("{}{}.tga", p, STATES[k]));
			}
			c.region = res.image(&format!("{p}_re.bmp"));
			if let Some(up) = &c.look[0] {
				c.w = up.width;
				c.h = up.height;
			}
		}
		true
	}

	pub fn get(&mut self, name: &str) -> Option<&mut Control> {
		self.controls.iter_mut().find(|c| c.name == name)
	}

	pub fn set_graphic(&mut self, res: &mut MenuResources, control: &str, name: &str) {
		if let Some(c) = self.get(control) {
			c.picture = res.image(name);
		}
	}

	fn on_page(&self, c: &Control) -> bool {
		c.page < 0 || c.kind == Control::TAB || c.page == self.page
	}

	/// TWinControl.CanFocus
	fn can_focus(&self, i: usize) -> bool {
		let c = &self.controls[i];
		c.tab_seq >= 0 && c.visible && c.enabled && self.on_page(c)
	}

	/// Gives a control the focus (SetFocus).
	pub fn set_focus(&mut self, name: &str) {
		if let Some(i) = self.controls.iter().position(|c| c.name == name)
			&& self.can_focus(i)
		{
			self.focus = i as i32;
		}
	}

	/// The control with the focus, "" for none.
	pub fn focused(&self) -> &str {
		if self.focus >= 0 { &self.controls[self.focus as usize].name } else { "" }
	}

	/// The form is shown anew. The original makes its forms again each time: nothing
	/// painted yet, and the focus where FormShow (TBaseFormOneWay: btnNext) or the DFM puts
	/// it.
	pub fn shown(&mut self) {
		self.hover = -1;
		self.pressed = -1;
		self.dragging = -1;
		self.stepping = -1;
		self.focus = -1;
		self.active = true;
		self.sounds.clear();
		for c in &mut self.controls {
			c.state = Control::UP;
		}
		let first = match self.cls.as_str() {
			// their FormShow
			"TfrmStartInfo" | "TfrmStartInfoKeyBoard" => "btnOk1".to_string(),
			"TfrmNewPlayer" | "TfrmHighScoreDlg" => "txtName".to_string(),
			"TfrmDisplaySettings" => "btnOk".to_string(),
			_ if !self.dialog && self.controls.iter().any(|c| c.name == "btnNext") => "btnNext".to_string(),
			_ => self.active_control.clone(),
		};
		self.set_focus(&first);
	}

	/// A dialog over the form takes the mouse and the keys from it.
	pub fn set_active(&mut self, on: bool) {
		self.active = on;
		self.hover = -1;
		self.pressed = -1;
		self.dragging = -1;
		self.stepping = -1;
	}

	/// FUN_00468dd4
	fn state_of(&self, i: usize) -> i32 {
		let c = &self.controls[i];
		let i = i as i32;
		if !c.enabled {
			Control::DISABLED
		} else if c.checked || (i == self.pressed && i == self.hover) {
			Control::DOWN
		} else if i == self.hover {
			Control::HOVERED
		} else if i == self.focus && self.active {
			Control::FOCUSED
		} else {
			Control::UP
		}
	}

	/// The buttons' states as they are painted now: one that goes down is heard
	/// (OnButtonStateChange).
	pub fn paint_states(&mut self) {
		for i in 0..self.controls.len() {
			let c = &self.controls[i];
			if !c.is_button() || !c.visible || !self.on_page(c) {
				continue;
			}
			let s = self.state_of(i);
			let c = &mut self.controls[i];
			if s != c.state {
				c.state = s;
				if s == Control::DOWN && c.sound() != FormSound::None {
					self.sounds.push(c.sound());
				}
			}
		}
	}

	fn hit(&self, c: &Control, x: i32, y: i32) -> bool {
		if !c.visible || !c.enabled || x < c.x || y < c.y || x >= c.x + c.w || y >= c.y + c.h {
			return false;
		}
		// The region bitmap: the colour of its bottom left pixel is outside (Delphi's
		// TransparentMode tmAuto), everything else inside.
		if let Some(r) = &c.region {
			if x - c.x < r.width && y - c.y < r.height {
				let outside = r.pixels[(r.height - 1) as usize * r.width as usize] & 0xffffff;
				return (r.pixels[(y - c.y) as usize * r.width as usize + (x - c.x) as usize] & 0xffffff) != outside;
			}
		}
		true
	}

	pub fn draw(&self, cv: &mut Canvas, res: &MenuResources) {
		if !self.dialog {
			cv.clear(rgb(0, 0, 0));
		}
		if let Some(bg) = &self.background {
			cv.blit(bg, self.x, self.y, 1.0);
		} else if self.dialog {
			// A plain Delphi form face (clBtnFace) under its controls.
			cv.fill(self.x, self.y, self.w, self.h, rgb(212, 208, 200), 1.0);
		}
		for (i, c) in self.controls.iter().enumerate() {
			if !c.visible || !self.on_page(c) {
				continue;
			}
			match c.kind {
				Control::IMAGE | Control::GRAPHIC => {
					if let Some(p) = &c.picture {
						cv.blit(p, c.x, c.y, 1.0);
					}
				}
				Control::BUTTON | Control::RADIO | Control::CHECK => {
					let s = match self.state_of(i) {
						Control::DISABLED => 4,
						Control::DOWN => 2,
						Control::HOVERED => 1,
						Control::FOCUSED => 3,
						_ => 0,
					};
					if let Some(img) = c.look[s].as_ref().or(c.look[0].as_ref()) {
						cv.blit(img, c.x, c.y, 1.0);
					} else if c.caption != c.name {
						// A plain Delphi control (no TGDI look): a grey box with its
						// caption, a mark when checked. Placeholder captions (the
						// control's own name) stay undrawn, as before.
						cv.fill(c.x, c.y, c.w, c.h, rgb(192, 192, 192), 1.0);
						if let Some(font) = &res.font {
							let mut t = c.caption.clone();
							if c.checked && (c.kind == Control::CHECK || c.kind == Control::RADIO) {
								t = format!("x {}", t);
							}
							// A box as narrow as its mark (chkMipMapping, 17 wide) has no room
							// for the caption: Windows clips it.
							if c.w <= 21 {
								t = if c.checked { "x".into() } else { String::new() };
							}
							font.draw(cv, c.x + 3, c.y + (c.h - c.font_px as i32) / 2, &t, c.font_px, rgb(0, 0, 0));
						}
					}
					if let Some(font) = &res.font {
						if let (true, Some((l, t, r, b))) = (c.show_caption, c.caption_rect) {
							let x = l + ((r - l) as f32 - font.width(&c.caption, c.font_px)) as i32 / 2;
							let y = t + (b - t - c.font_px as i32) / 2;
							font.draw(cv, c.x + x, c.y + y, &c.caption, c.font_px, c.colour);
						} else if c.show_caption && !c.caption.is_empty() {
							font.draw(
								cv,
								c.x + ((c.w as f32 - font.width(&c.caption, c.font_px)) / 2.0) as i32,
								if c.caption_middle {
									c.y + (c.h - c.font_px as i32) / 2
								} else {
									c.y + c.h - c.font_px as i32 - 12
								},
								&c.caption,
								c.font_px,
								c.colour,
							);
						}
					}
				}
				Control::LABEL => {
					if let Some(font) = &res.font {
						if !c.caption.is_empty() {
							let lines = if c.wrap {
								font.wrap(&c.caption, c.font_px, c.w as f32)
							} else {
								vec![c.caption.clone()]
							};
							let lh = c.font_px * 1.15;
							for (l, line) in lines.iter().enumerate() {
								let mut lx = c.x;
								if c.centre {
									lx += ((c.w as f32 - font.width(line, c.font_px)) / 2.0) as i32;
								}
								font.draw(cv, lx, c.y + (l as f32 * lh) as i32, line, c.font_px, c.colour);
							}
						}
					}
				}
				Control::SLIDER => {
					if let Some(p) = &c.picture {
						cv.blit(p, c.x, c.y, 1.0);
					}
					if let Some(thumb) = &c.look[0] {
						cv.blit(thumb, c.x + needle(c), c.y, 1.0);
					}
				}
				Control::EDIT => {
					cv.fill(c.x, c.y, c.w, c.h, c.back, 1.0);
					let t = format!("{}{}", c.caption, if (sys_ticks() / 500) % 2 != 0 { "_" } else { "" });
					if let Some(font) = &res.font {
						font.draw(cv, c.x + 3, c.y + (c.h - c.font_px as i32) / 2, &t, c.font_px, c.colour);
					}
				}
				// A tab sheet's header: a raised tab when active.
				Control::TAB => {
					let col = if c.tab == self.page { rgb(220, 220, 220) } else { rgb(160, 160, 160) };
					cv.fill(c.x, c.y, c.w, c.h, col, 1.0);
					if let Some(font) = &res.font
						&& !c.caption.is_empty()
					{
						let lx = c.x + ((c.w as f32 - font.width(&c.caption, c.font_px)) / 2.0) as i32;
						font.draw(cv, lx, c.y + (c.h - c.font_px as i32) / 2, &c.caption, c.font_px, rgb(0, 0, 0));
					}
				}
				// A group box: its frame, broken by its caption.
				Control::GROUP => {
					let grey = rgb(128, 128, 128);
					let top = c.y + c.font_px as i32 / 2;
					cv.fill(c.x, top, c.w, 1, grey, 1.0);
					cv.fill(c.x, c.y + c.h - 1, c.w, 1, grey, 1.0);
					cv.fill(c.x, top, 1, c.y + c.h - top, grey, 1.0);
					cv.fill(c.x + c.w - 1, top, 1, c.y + c.h - top, grey, 1.0);
					if let Some(font) = &res.font
						&& !c.caption.is_empty()
						&& c.caption != c.name
					{
						let w = font.width(&c.caption, c.font_px) as i32;
						cv.fill(c.x + 8, c.y, w + 4, c.font_px as i32, rgb(212, 208, 200), 1.0);
						font.draw(cv, c.x + 10, c.y, &c.caption, c.font_px, rgb(0, 0, 0));
					}
				}
				Control::COMBO => {
					cv.fill(c.x, c.y, c.w, c.h, c.back, 1.0);
					if let Some(font) = &res.font {
						let t = usize::try_from(c.value).ok().and_then(|v| c.items.get(v)).cloned().unwrap_or_default();
						font.draw(cv, c.x + 3, c.y + (c.h - c.font_px as i32) / 2, &t, c.font_px, c.colour);
						font.draw(cv, c.x + c.w - 14, c.y + (c.h - c.font_px as i32) / 2, "v", c.font_px, c.colour);
					}
				}
				_ => {}
			}
		}
		for e in &self.extras {
			if let Some(img) = &e.img {
				cv.blit(img, e.x, e.y, 1.0);
			}
		}
	}

	/// The text field's text (the form's first TEdit).
	pub fn text(&mut self) -> &mut String {
		match self.controls.iter_mut().find(|c| c.kind == Control::EDIT) {
			Some(c) => &mut c.caption,
			None => &mut self.no_text,
		}
	}

	/// Mouse and keys: hovering, pressing, clicking (runs the control's handler).
	pub fn input(&mut self, inp: &SysInput) {
		for c in &mut self.controls {
			if c.kind != Control::EDIT || !c.visible {
				continue;
			}
			let mut k = 0;
			while k < inp.backspaces && !c.caption.is_empty() {
				c.caption.pop();
				k += 1;
			}
			for ch in inp.text.chars() {
				if (ch as u32) >= 32 && (c.max_length == 0 || (c.caption.chars().count() as i32) < c.max_length) {
					c.caption.push(ch);
				}
			}
			break;
		}
		self.slide(inp, sys_ticks());
		self.hover = -1;
		for i in (0..self.controls.len()).rev() {
			let c = &self.controls[i];
			let clickable = c.kind == Control::BUTTON
				|| c.kind == Control::RADIO
				|| c.kind == Control::CHECK
				|| c.kind == Control::TAB
				|| c.kind == Control::COMBO
				|| ((c.kind == Control::LABEL || c.kind == Control::IMAGE || c.kind == Control::GRAPHIC)
					&& !c.on_click.is_empty());
			if !self.on_page(c) {
				continue;
			}
			if clickable && self.hit(c, inp.mouse_x, inp.mouse_y) {
				self.hover = i as i32;
				break;
			}
		}
		if inp.mouse_pressed {
			self.pressed = self.hover;
			// TWinControlWrapper's mouse down takes the focus.
			if self.hover >= 0 && self.can_focus(self.hover as usize) {
				self.focus = self.hover;
			}
			self.paint_states();
		}
		if inp.mouse_clicked && trace() {
			println!(
				"menu: click at {},{} on {} (pressed {})",
				inp.mouse_x,
				inp.mouse_y,
				if self.hover >= 0 { self.controls[self.hover as usize].name.as_str() } else { "nothing" },
				self.pressed
			);
		}
		if inp.mouse_clicked {
			if self.pressed >= 0 && self.pressed == self.hover {
				self.activate(self.pressed as usize);
			}
			self.pressed = -1;
		}
	}

	/// The sliders (TDaviGraphicSlider): the needle can be dragged; the track beside it
	/// steps 5 (LargeStep) towards the mouse, again after 250 ms (DelayTime) and then every
	/// 50 (RepeatTime) until the needle is under it.
	fn slide(&mut self, inp: &SysInput, now: u32) {
		if inp.mouse_pressed {
			self.dragging = -1;
			self.stepping = -1;
			for i in 0..self.controls.len() {
				let c = &self.controls[i];
				if c.kind == Control::SLIDER
					&& c.visible && self.on_page(c)
					&& inp.mouse_x >= c.x
					&& inp.mouse_x < c.x + c.w
					&& inp.mouse_y >= c.y
					&& inp.mouse_y < c.y + c.h
				{
					if on_needle(c, inp) {
						self.dragging = i as i32;
						self.drag_at = inp.mouse_x - c.x - needle(c);
					} else {
						self.step_slider(i, inp);
						self.stepping = i as i32;
						self.step_next = now.wrapping_add(250);
					}
					break;
				}
			}
		} else if self.dragging >= 0 && (inp.mouse_down || inp.mouse_clicked) {
			let c = &self.controls[self.dragging as usize];
			let range = c.w - needle_width(c);
			let left = (inp.mouse_x - c.x - self.drag_at).clamp(0, range.max(0));
			// TDaviSliderNeedle's mouse move: only a needle that moves sets the position.
			if range > 0 && left != needle(c) {
				self.set_slider(self.dragging as usize, left * 100 / range);
			}
		} else if self.stepping >= 0 && inp.mouse_down && now.wrapping_sub(self.step_next) as i32 >= 0 {
			let i = self.stepping as usize;
			if on_needle(&self.controls[i], inp) {
				self.stepping = -1;
			} else {
				self.step_slider(i, inp);
				self.step_next = now.wrapping_add(50);
			}
		}
		if !inp.mouse_down {
			self.dragging = -1;
			self.stepping = -1;
		}
	}

	/// TDaviGraphicSlider.dynamic_ffda
	fn step_slider(&mut self, i: usize, inp: &SysInput) {
		let c = &self.controls[i];
		let d = if inp.mouse_x - c.x < c.w * c.value / 100 { -5 } else { 5 };
		self.set_slider(i, c.value + d);
	}

	/// TDaviGraphicSlider.SetPosition: a new position calls OnChange.
	pub fn set_slider(&mut self, i: usize, value: i32) {
		let c = &mut self.controls[i];
		if value == c.value {
			return;
		}
		c.value = value.clamp(0, 100);
		if let Some(h) = self.handlers.get_mut(&c.on_change) {
			h();
		}
	}

	/// The dialog keys: Enter clicks the button with the focus and Escape the one that
	/// cancels (TCustomGDIButton.CMDialogKey); the arrows go to the next control of the same
	/// panel, Tab to the next tab stop. Space presses the button.
	pub fn key(&mut self, key: i32) {
		const KEY_TAB: i32 = 9;
		let f = self.focus;
		let kind = if f >= 0 && self.can_focus(f as usize) { self.controls[f as usize].kind } else { -1 };
		let button = kind >= 0 && self.controls[f as usize].is_button();
		match key {
			KEY_ENTER if button => self.activate(f as usize),
			// txtNameKeyDown
			KEY_ENTER if kind == Control::EDIT => self.click("btnOk1"),
			KEY_ESCAPE => {
				let on = (0..self.controls.len()).find(|&i| {
					let c = &self.controls[i];
					c.cancel && c.visible && c.enabled
				});
				if let Some(i) = on {
					self.activate(i);
				}
			}
			KEY_SPACE if button => {
				let was = (self.hover, self.pressed);
				(self.hover, self.pressed) = (f, f);
				self.paint_states();
				(self.hover, self.pressed) = was;
				self.activate(f as usize);
			}
			KEY_UP | KEY_DOWN if kind == Control::COMBO => {
				let d = if key == KEY_UP { -1 } else { 1 };
				self.choose(f as usize, d, false);
			}
			KEY_LEFT | KEY_RIGHT if kind == Control::COMBO => {}
			// TDaviGraphicSlider's KeyDown (0x46ad20, it takes the arrows: 0x46b0a0): left
			// and down -1, up and right +1, the page keys LargeStep (5), End to Min and
			// Home to Max.
			KEY_LEFT | KEY_DOWN | KEY_UP | KEY_RIGHT | KEY_PAGE_UP | KEY_PAGE_DOWN | KEY_END | KEY_HOME
				if kind == Control::SLIDER =>
			{
				let v = self.controls[f as usize].value;
				let new = match key {
					KEY_LEFT | KEY_DOWN => v - 1,
					KEY_UP | KEY_RIGHT => v + 1,
					KEY_PAGE_UP => v + 5,
					KEY_PAGE_DOWN => v - 5,
					KEY_END => 0,
					_ => 100,
				};
				self.set_slider(f as usize, new.clamp(0, 100));
			}
			KEY_LEFT | KEY_UP | KEY_RIGHT | KEY_DOWN if kind != Control::EDIT => {
				self.focus_next(key == KEY_RIGHT || key == KEY_DOWN, true);
			}
			KEY_TAB => self.focus_next(true, false),
			_ => {}
		}
	}

	/// TWinControl.SelectNext: siblings only (the arrows), or tab stops only (Tab).
	fn focus_next(&mut self, forward: bool, siblings: bool) {
		if self.focus < 0 {
			return;
		}
		let mut order: Vec<usize> = (0..self.controls.len()).filter(|&i| self.controls[i].tab_seq >= 0).collect();
		order.sort_by_key(|&i| self.controls[i].tab_seq);
		let Some(at) = order.iter().position(|&i| i == self.focus as usize) else {
			return;
		};
		let n = order.len();
		for k in 1..n {
			let i = order[if forward { (at + k) % n } else { (at + n - k) % n }];
			let (c, o) = (&self.controls[i], &self.controls[self.focus as usize]);
			// A radio button is a tab stop while it is the one chosen (SetTabStop in 0x4905a0).
			let stop = if c.kind == Control::RADIO { c.checked } else { c.tab_stop };
			let wanted = if siblings { c.group == o.group && c.page == o.page } else { stop };
			if self.can_focus(i) && wanted {
				self.focus = i as i32;
				return;
			}
		}
	}

	/// Another item of a combo box, wrapping around when clicked through.
	fn choose(&mut self, i: usize, d: i32, wrap: bool) {
		let c = &mut self.controls[i];
		let n = c.items.len() as i32;
		if n == 0 {
			return;
		}
		let v = if wrap { (c.value + d).rem_euclid(n) } else { (c.value + d).clamp(0, n - 1) };
		if v == c.value {
			return;
		}
		c.value = v;
		if let Some(h) = self.handlers.get_mut(&c.on_change) {
			h();
		}
	}

	/// Clicks a control as the mouse would (Delphi's Click: a label's OnClick clicks its
	/// radio button, say).
	pub fn click(&mut self, name: &str) {
		for i in 0..self.controls.len() {
			let c = &self.controls[i];
			if c.name == name && c.visible && c.enabled {
				self.activate(i);
				return;
			}
		}
	}

	fn activate(&mut self, i: usize) {
		if self.controls[i].kind == Control::TAB {
			self.page = self.controls[i].tab;
			return;
		}
		if self.controls[i].kind == Control::COMBO {
			self.choose(i, 1, true);
			return;
		}
		if self.controls[i].kind == Control::RADIO {
			let group = self.controls[i].group.clone();
			for o in &mut self.controls {
				if o.kind == Control::RADIO && o.group == group {
					o.checked = false;
				}
			}
			self.controls[i].checked = true;
		} else if self.controls[i].kind == Control::CHECK {
			self.controls[i].checked = !self.controls[i].checked;
		}
		let c = &self.controls[i];
		let key = if c.on_click.is_empty() { &c.name } else { &c.on_click };
		let h = self.handlers.get_mut(key);
		if trace() {
			println!(
				"menu: {} clicked {} ({}){}",
				self.cls,
				c.name,
				c.on_click,
				if h.is_none() { ": no handler" } else { "" }
			);
		}
		if let Some(h) = h {
			h();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::menu::delphi::test_program;

	#[test]
	fn strtoll_base_zero() {
		assert_eq!(strtoll0("0x00ffffff"), 0xffffff);
		assert_eq!(strtoll0("  255"), 255);
		assert_eq!(strtoll0("010"), 8);
		assert_eq!(strtoll0("-0x10"), -16);
		assert_eq!(strtoll0("0x"), 0);
		assert_eq!(strtoll0("junk"), 0);
	}

	/// Three buttons, two radio buttons and a slider, as TfrmMainScreen and TfrmOptions mix
	/// them, without the game's files.
	fn sample() -> Form {
		let mut f = Form::default();
		let mut add = |kind: i32, name: &str, x: i32, definition: &str, seq: i32| {
			f.controls.push(Control {
				kind,
				name: name.to_string(),
				definition: definition.to_string(),
				x,
				w: 40,
				h: 40,
				tab_seq: seq,
				tab_stop: true,
				..Default::default()
			});
		};
		add(Control::BUTTON, "btnNext", 0, "gdfBtnNext", 0);
		add(Control::BUTTON, "btnClose", 50, "gdfBtnClose", 3);
		add(Control::RADIO, "optA", 100, "gdfRadioBtn", 1);
		add(Control::RADIO, "optB", 150, "gdfRadioBtn", 2);
		add(Control::SLIDER, "slider", 200, "defSlider", -1);
		f.controls[1].cancel = true;
		f.controls[4].w = 106;
		f
	}

	fn count(f: &mut Form, name: &str) -> Rc<std::cell::Cell<i32>> {
		let n = Rc::new(std::cell::Cell::new(0));
		let m = n.clone();
		f.handlers.insert(name.to_string(), Box::new(move || m.set(m.get() + 1)));
		n
	}

	fn mouse(x: i32, pressed: bool, down: bool, clicked: bool) -> SysInput {
		SysInput {
			mouse_x: x,
			mouse_y: 5,
			mouse_pressed: pressed,
			mouse_down: down,
			mouse_clicked: clicked,
			..Default::default()
		}
	}

	#[test]
	fn buttons_sound_when_they_go_down() {
		let mut f = sample();
		f.shown();
		let clicks = count(&mut f, "btnNext");
		f.paint_states();
		f.input(&mouse(10, false, false, false));
		f.paint_states();
		assert!(f.sounds.is_empty(), "no hover sound");
		f.input(&mouse(10, true, true, false));
		assert_eq!(f.sounds, [FormSound::Button]);
		assert_eq!(clicks.get(), 0);
		f.input(&mouse(10, false, false, true));
		f.paint_states();
		assert_eq!((f.sounds.len(), clicks.get()), (1, 1));
		// Pressed and released between two polls: heard all the same.
		f.input(&mouse(10, true, false, true));
		f.paint_states();
		assert_eq!((f.sounds.len(), clicks.get()), (2, 2));
	}

	#[test]
	fn radio_sounds_once_and_when_shown_checked() {
		let mut f = sample();
		f.controls[2].checked = true;
		f.shown();
		f.paint_states();
		assert_eq!(f.sounds, [FormSound::Radio]);
		f.input(&mouse(160, true, true, false));
		f.input(&mouse(160, false, false, true));
		f.paint_states();
		assert_eq!(f.sounds, [FormSound::Radio, FormSound::Radio]);
		assert!(f.controls[3].checked && !f.controls[2].checked);
	}

	#[test]
	fn dialog_keys() {
		let mut f = sample();
		let (next, close) = (count(&mut f, "btnNext"), count(&mut f, "btnClose"));
		f.controls[2].checked = true;
		f.shown();
		assert_eq!(f.focused(), "btnNext");
		f.key(KEY_ENTER);
		f.key(KEY_SPACE);
		assert_eq!(next.get(), 2);
		f.key(KEY_RIGHT);
		assert_eq!(f.focused(), "optA");
		f.key(KEY_DOWN);
		assert_eq!(f.focused(), "optB");
		f.key(KEY_ENTER);
		assert!(f.controls[3].checked);
		f.key(KEY_LEFT);
		f.key(KEY_LEFT);
		f.key(KEY_LEFT);
		assert_eq!(f.focused(), "btnClose");
		// Tab passes the radio buttons that aren't chosen.
		f.key(9);
		f.key(9);
		assert_eq!(f.focused(), "optB");
		f.key(KEY_ESCAPE);
		assert_eq!(close.get(), 1);
		f.controls[1].visible = false;
		f.key(KEY_ESCAPE);
		assert_eq!(close.get(), 1);
	}

	#[test]
	fn slider_steps_and_drags() {
		// Width 106 with the needle's 6: a pixel per position.
		let mut f = sample();
		f.controls[4].value = 50;
		f.slide(&mouse(300, true, true, false), 1000);
		assert_eq!(f.controls[4].value, 55);
		f.slide(&mouse(300, false, true, false), 1249);
		assert_eq!(f.controls[4].value, 55);
		f.slide(&mouse(300, false, true, false), 1250);
		f.slide(&mouse(300, false, true, false), 1299);
		assert_eq!(f.controls[4].value, 60);
		f.slide(&mouse(300, false, true, false), 1300);
		assert_eq!(f.controls[4].value, 65);
		f.slide(&mouse(300, false, false, true), 1310);
		// Held 3 pixels into the needle: it doesn't jump.
		f.slide(&mouse(268, true, true, false), 2000);
		assert_eq!(f.controls[4].value, 65);
		f.slide(&mouse(258, false, true, false), 2010);
		assert_eq!(f.controls[4].value, 55);
		f.slide(&mouse(0, false, true, false), 2020);
		assert_eq!(f.controls[4].value, 0);
		// The keys, with the focus on it (0x46ad20).
		f.controls[4].tab_seq = 4;
		f.focus = 4;
		for (key, value) in [(KEY_HOME, 100), (KEY_DOWN, 99), (KEY_PAGE_DOWN, 94), (KEY_RIGHT, 95), (KEY_END, 0)] {
			f.key(key);
			assert_eq!(f.controls[4].value, value);
		}
	}

	#[test]
	fn dialogs_get_their_buttons_in_code() {
		assert_eq!(dialog_definition("TfrmUnlock", "btnOk1"), Some("gdfBtnOkSingleDlg"));
		assert_eq!(dialog_definition("TfrmPlayer", "btnOk1"), Some("gdfBtnOkDlg"));
		assert_eq!(dialog_definition("TfrmPlayer", "btnClose"), Some("gdfBtnCloseDlg"));
		assert_eq!(dialog_definition("TfrmPlayer", "btnCancel"), None);
	}

	#[test]
	fn main_screen_loads() {
		let Some(prog) = test_program() else {
			return;
		};
		let dir = crate::res::archive::find_file_ci(&crate::res::archive::test_data(), "MenuData");
		let mut rcs = NamedArchive::default();
		assert!(rcs.open(&dir, "MenuRcs"));
		let mut caps = IniFile::default();
		caps.load(&crate::res::archive::find_file_ci(&dir, "MenuCaps.ini"));
		let mut res = MenuResources {
			prog: Some(Rc::new(prog)),
			rcs: Some(Rc::new(rcs)),
			caps: Some(Rc::new(caps)),
			dir,
			..Default::default()
		};
		let mut main = Form::default();
		let prefixes: BTreeMap<String, String> =
			[("gdfBtnTour", "tour"), ("gdfBtnQR", "quick"), ("gdfBtnOptions", "optio"), ("gdfBtnPlayer", "playe")]
				.into_iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect();
		assert!(main.load(&mut res, "TfrmMainScreen", &prefixes));
		assert!(main.background.is_some());
		assert!(!main.dialog);
		assert!(main.controls.iter().any(|c| c.kind == Control::BUTTON && c.look[0].is_some()));
		assert!(main.get("btnClose").is_some());
	}
}
