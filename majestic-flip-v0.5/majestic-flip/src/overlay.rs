//! Состояния оверлея: отдельно от окна, поэтому тестируются без GUI.
//!
//! - Hidden: оверлей ничего не рисует и пропускает мышь в игру. Окно при этом живо:
//!   цикл интерфейса продолжает работать и принимает горячие клавиши.
//! - Interactive: оверлей нарисован и принимает клики.
//! - ClickThrough: оверлей нарисован, но мышь проходит сквозь окно (только просмотр).
//!
//! Ограничение: пропуск кликов действует на всё окно целиком. Пропуск только через
//! прозрачные пиксели требует Win32 layered window с per-pixel hit-test, которого
//! у eframe 0.24 нет. Это отмечено в отчёте.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayState {
    Hidden,
    Interactive,
    ClickThrough,
}

impl OverlayState {
    /// F8: показать или скрыть оверлей.
    pub fn on_toggle_visible(self) -> Self {
        match self {
            OverlayState::Hidden => OverlayState::Interactive,
            _ => OverlayState::Hidden,
        }
    }

    /// F9: переключить прохождение мыши. Из Hidden ничего не меняет.
    pub fn on_toggle_click_through(self) -> Self {
        match self {
            OverlayState::Interactive => OverlayState::ClickThrough,
            OverlayState::ClickThrough => OverlayState::Interactive,
            OverlayState::Hidden => OverlayState::Hidden,
        }
    }

    /// Нужно ли рисовать интерфейс.
    pub fn draws_ui(self) -> bool {
        !matches!(self, OverlayState::Hidden)
    }

    /// Нужно ли пропускать мышь сквозь окно.
    pub fn mouse_passthrough(self) -> bool {
        matches!(self, OverlayState::Hidden | OverlayState::ClickThrough)
    }

    pub fn label(self) -> &'static str {
        match self {
            OverlayState::Hidden => "скрыт (F8 — показать)",
            OverlayState::Interactive => "открыт, клики работают (F8 — скрыть, F9 — сквозной режим)",
            OverlayState::ClickThrough => "сквозной режим: мышь проходит в игру (F9 — вернуть клики, F8 — скрыть)",
        }
    }
}

impl Default for OverlayState {
    fn default() -> Self {
        OverlayState::Hidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f8_cycles_hidden_and_visible() {
        let s = OverlayState::default();
        assert_eq!(s, OverlayState::Hidden);
        let s = s.on_toggle_visible();
        assert_eq!(s, OverlayState::Interactive);
        assert_eq!(s.on_toggle_visible(), OverlayState::Hidden);
    }

    #[test]
    fn f8_from_click_through_hides() {
        assert_eq!(OverlayState::ClickThrough.on_toggle_visible(), OverlayState::Hidden);
    }

    #[test]
    fn f9_switches_click_through_when_visible() {
        let s = OverlayState::Interactive.on_toggle_click_through();
        assert_eq!(s, OverlayState::ClickThrough);
        assert_eq!(s.on_toggle_click_through(), OverlayState::Interactive);
    }

    #[test]
    fn f9_ignored_while_hidden() {
        assert_eq!(OverlayState::Hidden.on_toggle_click_through(), OverlayState::Hidden);
    }

    #[test]
    fn passthrough_and_drawing_rules() {
        assert!(!OverlayState::Hidden.draws_ui());
        assert!(OverlayState::Hidden.mouse_passthrough());
        assert!(OverlayState::Interactive.draws_ui());
        assert!(!OverlayState::Interactive.mouse_passthrough());
        assert!(OverlayState::ClickThrough.draws_ui());
        assert!(OverlayState::ClickThrough.mouse_passthrough());
    }

    #[test]
    fn repeated_hotkeys_return_to_same_state() {
        let mut s = OverlayState::Hidden;
        for _ in 0..4 {
            s = s.on_toggle_visible();
        }
        assert_eq!(s, OverlayState::Hidden);
    }
}
