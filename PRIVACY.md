# Конфиденциальность

- **Сеть.** Приложение отправляет запросы на `https://api.anthropic.com` (`/api/oauth/usage` и
  `/api/oauth/profile`) и раз в сутки проверяет новую версию в релизах этого проекта на GitHub
  (отключается настройкой `auto_update`). Токен и данные об использовании на GitHub не отправляются.
  Других серверов, аналитики и телеметрии нет.
- **История Claude Code** (`~/.claude/projects`) читается только на этом компьютере. Из неё берутся
  время, модель и число токенов, тексты сообщений не сохраняются и никуда не отправляются.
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

**Privacy (English).** The app talks to `api.anthropic.com` and, once a day,
to the GitHub releases of this project (`auto_update` turns that off). It counts tokens from the local
Claude Code history without keeping or sending any message text. It reads the Claude Code OAuth token
before each request and never stores or logs it. It keeps the last percentages, reset times and the end
of a rate-limit pause in `usage-cache.json` in the system cache folder (no e-mail, plan or token), and
writes nothing else except the optional start-at-login entry.
