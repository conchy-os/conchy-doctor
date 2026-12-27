# Conchy Doctor

Проверьте, почему не открывается диалог выбора файлов, пропал звук или рабочий стол перешёл на программный рендеринг. Запустите `conchy-doctor` в терминале текущего сеанса и посмотрите строки с предупреждениями.

[Conchy OS](https://github.com/conchy-os/conchy-os) · [Сеанс](https://github.com/conchy-os/conchy-session) · [Порталы](https://github.com/conchy-os/conchy-portal) · [Настройки](https://github.com/conchy-os/conchy-config)

## Пример отчёта

```text
$ conchy-doctor
✓ GPU                  AMD Radeon Graphics (RADV RENOIR) — GPU rendering
✓ Wayland              wayland-1, compositor 26.04 (0c4e331d)
✗ Portals              0 of 9 interfaces have a backend
    → No conchy-portals.conf: portals pick backends at random, …
⚠ Audio                PipeWire runs, but without the PulseAudio bridge
✓ D-Bus & environment  Session bus and environment are in place
✓ Login session        elogind: session 1 on seat0, active
✓ Polkit               conchy-shell is the authentication agent (unix-session 1)
✓ Configuration        5 config file(s) parse
✓ Session logs         6 log(s), no recent crashes
✓ Components           7 installed

7 ok · 1 warning(s) · 1 problem(s)
```

Утилита читает файлы и запрашивает состояние служб по D-Bus. Настройки системы остаются без изменений. Код выхода `1` — найдена хотя бы одна проблема (`✗`).

Перед публикацией архива `--bundle` просмотрите его содержимое и уберите личные данные.

## Что проверяется

| Проверка | Что смотрит |
|---|---|
| **GPU** | Устройства Vulkan и драйверы DRM ядра. Прямо говорит, если рендер **программный** (llvmpipe/lavapipe, виртуалка без 3D-ускорения), что это значит и как включить ускорение. Показывает, на чём рисует `conchy-shell` (из его лога). |
| **Wayland** | Сокет `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP`, версию `conchy-wm` через его IPC. |
| **Portals** | `conchy-portals.conf`, файлы `*.portal`, какой бэкенд обслуживает FileChooser, Screenshot, ScreenCast, Settings и др., отвечает ли он на шине. |
| **Audio** | PipeWire, WirePlumber, pipewire-pulse. |
| **D-Bus & environment** | Сессионная шина, переменные рабочего стола, `XDG_RUNTIME_DIR` (владелец, права 700), обновил ли `conchy-session` окружение D-Bus activation (по `session.log`). |
| **Login session** | Сессия elogind/logind этого процесса: id, seat, активна ли. |
| **Polkit** | polkitd, `polkit-agent-helper-1` (сокет или setuid), зарегистрирован ли `conchy-shell` агентом (по его логу). |
| **Configuration** | Каждый `~/.config/conchy/*.kdl` разбирается; ошибки — с файлом, строкой и колонкой. |
| **Session logs** | Логи `conchy-session` (`~/.local/state/conchy/logs`): сработала ли защита от цикла падений, падали ли службы. |
| **Components** | Программы Conchy: из пакета (версия из `xbps-query` / `pacman`) или локальная сборка, запущены ли. |

## Использование

```sh
conchy-doctor                 # отчёт в терминале
conchy-doctor --json          # тот же отчёт в JSON — для скриптов и ИИ-помощника
conchy-doctor --bundle        # плюс архив conchy-doctor-<дата>.tar.gz в текущем каталоге
conchy-doctor --bundle report.tar.gz
```

### Архив `--bundle`

Внутри: `report.txt`, `report.json`, `system/` (os-release, uname, отобранные переменные окружения, `lspci -nnk`), `logs/` (логи сессии, только хвост длинных), `config/conchy/*.kdl`, `config/xdg-desktop-portal/*.conf` и `MANIFEST.txt` со списком того, что вошло и что нет.

Архив можно отправлять: из него **вычищаются секреты**:

- ссылки подписок и прокси vpnx (`vless://`, `vmess://`, `trojan://`, `ss://`, `hysteria2://`, …);
- у любых веб-адресов остаётся только хост (`https://sub.example.net/<redacted>`);
- токены (GitHub, Slack, AWS, `Bearer`, JWT), значения `password`, `psk`, `token`, `secret`, `api-key`, `uuid` и подобных;
- домашний каталог показан как `~`, имя пользователя и компьютера — как `<user>` и `<host>`.

Не читаются вовсе: `~/.config/conchy/vpnx/` (ссылка подписки и профиль), подключения NetworkManager, связки ключей. Сжатые логи не берутся — их нельзя проверить на секреты. Файл архива создаётся с правами `600`.

## Сборка

```sh
cargo build --release
```

Зависимости во время работы: `libvulkan.so.1` (vulkan-loader) — без неё проверка GPU так и скажет; `lspci` (pciutils) — по желанию.
