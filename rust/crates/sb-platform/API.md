# sb-platform
Go functions map to snake_case. Lock ownership is File RAII. Errors are io::Error
(WouldBlock means ErrLocked), or anyhow for app operations. Login-shell lookup
has a five-second timeout; relaunch_with injects an exit callback for testing.
NativePlatform is the temporary integration boundary for macOS UI-thread work.
Install it once with set_native before UI operations; callbacks never run under
URL registry locks. Native requests fail explicitly until an adapter is installed.
Key/capability constants: MOD_KEY, MOD_LABEL, SHIFT_LABEL, BACKSPACE_LABEL,
HAS_NOTIFICATIONS, HAS_FILE_DIALOG, HAS_WINDOW_SHOT. Also exposes
use_path_from_login_shell, desktop_quote, with_default_app, and servers_in.
