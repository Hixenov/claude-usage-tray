# Конфиденциальность

- **Сеть.** Приложение отправляет запросы только на `https://api.anthropic.com`
  (`/api/oauth/usage` и `/api/oauth/profile`). Других серверов, аналитики и телеметрии нет.
- **Токен.** OAuth-токен Claude Code читается перед каждым запросом из переменной
  `CLAUDE_CODE_OAUTH_TOKEN`, из Связки ключей macOS или из `~/.claude/.credentials.json`.
  Он используется только в заголовке `Authorization`, нигде не сохраняется и не пишется в логи.
  Приложение не обновляет токен само — это делает Claude Code.
- **Данные об использовании.** Последние проценты, время сброса и конец паузы, о которой попросил
  сервер, сохраняются в `usage-cache.json` в папке кэша `dev.claude-usage-tray` (Windows —
  `%LOCALAPPDATA%`, macOS — `~/Library/Caches`, Linux — `~/.cache`). Почты, тарифа и токена там нет.
- **Что ещё записывается в систему:** только запись автозапуска, и только если вы включили
  «Запускать при входе» (Windows — `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`,
  macOS — LaunchAgent, Linux — `~/.config/autostart/`). Файл настроек приложение только читает.

---

**Privacy (English).** The app talks only to `api.anthropic.com`, reads the Claude Code OAuth token
before each request and never stores or logs it. It keeps the last percentages, reset times and the end
of a rate-limit pause in `usage-cache.json` in the system cache folder (no e-mail, plan or token), and
writes nothing else except the optional start-at-login entry.
