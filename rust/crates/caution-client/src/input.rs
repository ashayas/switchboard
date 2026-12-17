use std::time::{Duration, Instant};
use winit::{
    event::{ElementState, MouseButton},
    keyboard::{Key, ModifiersState, NamedKey},
};

#[derive(Debug, Clone)]
pub enum Input {
    PointerMove(f32, f32),
    Button {
        button: MouseButton,
        down: bool,
        x: f32,
        y: f32,
        modifiers: ModifiersState,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Key {
        key: Key,
        down: bool,
        repeat: bool,
        modifiers: ModifiersState,
    },
    Text(String),
    Preedit(String, Option<(usize, usize)>),
    ToggleMenubar,
    Focus(bool),
    FileDrag(bool),
    FileDrop(std::path::PathBuf),
}

/// Converts winit modifiers + logical key into `caution_ui::Key` matching Go's `input.go:uiKey`.
pub fn ui_key(key: &Key, mods: ModifiersState) -> Option<caution_ui::Key> {
    let mut k = mod_key(mods);
    match key {
        Key::Named(named) => {
            let name = match named {
                NamedKey::Tab => "Tab",
                NamedKey::Enter => "Enter",
                NamedKey::Space => " ",
                NamedKey::Escape => "Escape",
                NamedKey::Backspace => "Backspace",
                NamedKey::Delete => "Delete",
                NamedKey::ArrowLeft => "Left",
                NamedKey::ArrowRight => "Right",
                NamedKey::ArrowUp => "Up",
                NamedKey::ArrowDown => "Down",
                NamedKey::Home => "Home",
                NamedKey::End => "End",
                NamedKey::PageUp => "PageUp",
                NamedKey::PageDown => "PageDown",
                NamedKey::Insert => "Insert",
                NamedKey::F1 => "F1",
                NamedKey::F2 => "F2",
                NamedKey::F3 => "F3",
                NamedKey::F4 => "F4",
                NamedKey::F5 => "F5",
                NamedKey::F6 => "F6",
                NamedKey::F7 => "F7",
                NamedKey::F8 => "F8",
                NamedKey::F9 => "F9",
                NamedKey::F10 => "F10",
                NamedKey::F11 => "F11",
                NamedKey::F12 => "F12",
                _ => return None,
            };
            k.name = name.to_string();
            Some(k)
        }
        Key::Character(s) => {
            // Bare character presses insert text via Text/CharInput; only modifier chords go via KeyDown.
            let chord = mods.intersects(
                ModifiersState::SUPER | ModifiersState::CONTROL | ModifiersState::ALT,
            );
            if !chord || s.is_empty() {
                return None;
            }
            k.name = s.to_lowercase();
            Some(k)
        }
        _ => None,
    }
}

pub fn mod_key(mods: ModifiersState) -> caution_ui::Key {
    caution_ui::Key {
        name: String::new(),
        text: String::new(),
        meta: mods.super_key(),
        ctrl: mods.control_key(),
        shift: mods.shift_key(),
        alt: mods.alt_key(),
    }
}

/// Dispatches a logical `Input` event to `caution_ui::Ui`, matching Go's `terminal/input.go`.
pub fn dispatch_to_ui(ui: &mut caution_ui::Ui, input: &Input) {
    match input {
        Input::PointerMove(x, y) => ui.pointer_move(*x, *y),
        Input::Button {
            button,
            down,
            x,
            y,
            modifiers,
        } => {
            let bk = mod_key(*modifiers);
            match button {
                MouseButton::Right => {
                    if *down {
                        if !ui.button(3, true, *x, *y, &bk) && !ui.right_down(*x, *y) {
                            ui.context_click(*x, *y);
                        }
                    } else if !ui.button(3, false, *x, *y, &bk) {
                        ui.right_up(*x, *y);
                    }
                }
                MouseButton::Middle => {
                    ui.button(2, *down, *x, *y, &bk);
                }
                MouseButton::Back => {
                    if *down {
                        ui.aux_down(4);
                    }
                }
                MouseButton::Forward => {
                    if *down {
                        ui.aux_down(5);
                    }
                }
                MouseButton::Other(n) if *n == 4 || *n == 5 => {
                    if *down {
                        ui.aux_down(*n as i32);
                    }
                }
                MouseButton::Left if modifiers.control_key() => {
                    if *down && !ui.button(1, true, *x, *y, &bk) {
                        ui.context_click(*x, *y);
                    } else if !*down {
                        ui.button(1, false, *x, *y, &bk);
                    }
                }
                MouseButton::Left => {
                    if *down {
                        if modifiers.intersects(ModifiersState::SHIFT | ModifiersState::ALT)
                            && ui.button(1, true, *x, *y, &bk)
                        {
                            return;
                        }
                        ui.pointer_down(*x, *y);
                    } else if !ui.button(1, false, *x, *y, &bk) {
                        ui.pointer_up(*x, *y);
                    }
                }
                _ => {}
            }
        }
        Input::Wheel { x, y, dx, dy } => ui.wheel(*x, *y, *dx, *dy),
        Input::Key {
            key,
            down,
            modifiers,
            ..
        } => {
            if *down {
                if let Some(k) = ui_key(key, *modifiers) {
                    ui.key_down(&k);
                }
            }
        }
        Input::Text(s) => {
            for ch in s.chars() {
                ui.char_input(ch);
            }
        }
        Input::ToggleMenubar => ui.toggle_menubar(),
        Input::Focus(focused) => {
            ui.set_window_active(*focused);
            if !*focused {
                ui.hide_menubar();
            }
        }
        Input::Preedit(_, _) | Input::FileDrag(_) | Input::FileDrop(_) => {}
    }
}

/// Screensaver-style exit-on-input gate matching Go's `exitTriggers` (`input.go:137-170`):
/// ignores events during the first 500ms, then exits on any click/wheel/key or >=12px pointer travel.
pub struct ExitTrigger {
    armed_at: Option<Instant>,
    tracking: bool,
    last: (f32, f32),
    traveled: f32,
}

impl ExitTrigger {
    pub fn new(enabled: bool, now: Instant) -> Self {
        Self {
            armed_at: enabled.then(|| now + Duration::from_millis(500)),
            tracking: false,
            last: (0.0, 0.0),
            traveled: 0.0,
        }
    }

    pub fn on_input(&self, now: Instant) -> bool {
        self.armed_at.is_some_and(|at| now >= at)
    }

    pub fn on_move(&mut self, x: f32, y: f32, now: Instant) -> bool {
        let Some(at) = self.armed_at else {
            return false;
        };
        if !self.tracking {
            self.last = (x, y);
            self.tracking = true;
            return false;
        }
        let dx = (x - self.last.0).abs();
        let dy = (y - self.last.1).abs();
        self.last = (x, y);
        if now < at {
            return false;
        }
        self.traveled += dx + dy;
        self.traveled >= 12.0
    }
}

#[derive(Default)]
pub struct AltTap {
    armed: bool,
}

impl AltTap {
    pub fn key(
        &mut self,
        alt: bool,
        state: ElementState,
        repeat: bool,
        mods: ModifiersState,
    ) -> bool {
        if alt && state == ElementState::Pressed && !repeat {
            self.armed = !mods.intersects(
                ModifiersState::SHIFT | ModifiersState::CONTROL | ModifiersState::SUPER,
            );
        } else if alt && state == ElementState::Released {
            return std::mem::take(&mut self.armed);
        } else if !alt && state == ElementState::Pressed {
            self.cancel();
        }
        false
    }
    pub fn cancel(&mut self) {
        self.armed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ElementState::*;

    #[test]
    fn alt_tap() {
        let mut a = AltTap::default();
        for repeat in [false, true] {
            a.key(true, Pressed, false, ModifiersState::ALT);
            if repeat {
                a.key(true, Pressed, true, ModifiersState::ALT);
            }
            assert!(a.key(true, Released, false, ModifiersState::empty()));
        }
    }

    #[test]
    fn alt_chord() {
        let mut a = AltTap::default();
        a.key(true, Pressed, false, ModifiersState::ALT);
        a.key(false, Pressed, false, ModifiersState::ALT);
        assert!(!a.key(true, Released, false, ModifiersState::ALT));
        a.key(true, Pressed, false, ModifiersState::CONTROL);
        assert!(!a.key(true, Released, false, ModifiersState::empty()));
        a.key(true, Pressed, false, ModifiersState::ALT);
        a.cancel();
        assert!(!a.key(true, Released, false, ModifiersState::empty()));
        assert!(!a.key(true, Released, false, ModifiersState::empty()));
    }

    #[test]
    fn exit_trigger_matches_go() {
        let t0 = Instant::now();
        let mut ex = ExitTrigger::new(true, t0);
        assert!(!ex.on_input(t0));
        assert!(!ex.on_move(0.0, 0.0, t0));
        assert!(!ex.on_move(100.0, 0.0, t0 + Duration::from_millis(100)));
        let t1 = t0 + Duration::from_millis(600);
        assert!(ex.on_input(t1));
        assert!(!ex.on_move(105.0, 0.0, t1)); // +5 < 12
        assert!(ex.on_move(112.0, 0.0, t1)); // +7 -> 12 >= 12
    }

    #[test]
    fn ui_key_mapping() {
        assert_eq!(
            ui_key(&Key::Named(NamedKey::Enter), ModifiersState::empty())
                .unwrap()
                .name,
            "Enter"
        );
        assert!(ui_key(&Key::Character("a".into()), ModifiersState::empty()).is_none());
        let chord = ui_key(&Key::Character("K".into()), ModifiersState::SUPER).unwrap();
        assert_eq!(chord.name, "k");
        assert!(chord.meta);
    }
}
