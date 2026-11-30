<p align="center"><img src="assets/logo.png" width="84" height="84" alt="Логотип Shotbeam"></p>
<h1 align="center">Shotbeam</h1>
<p align="center"><strong>Снимайте, редактируйте и делитесь снимками.</strong></p>
<p align="center"><a href="README.md">English</a> · <a href="https://shotbeam.online/ru/">Официальный сайт</a> · <a href="https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1">Скачать превью</a></p>
<p align="center"><a href="https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml"><img src="https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml/badge.svg?branch=main" alt="Проверки Desktop CI"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/Windows-x64_preview-2563eb" alt="Превью Windows x64"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/macOS-Apple_Silicon_experimental-475569" alt="Экспериментальная сборка macOS Apple Silicon"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/Linux-x64_experimental-475569" alt="Экспериментальная сборка Linux x64"></a></p>
<p align="center"><a href="https://v2.tauri.app/"><img src="https://img.shields.io/badge/Tauri-2-0891b2" alt="Tauri 2"></a> <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-desktop_core-92400e" alt="Ядро на Rust"></a> <a href="https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1"><img src="https://img.shields.io/github/v/release/Therealwh/Shotbeam?include_prereleases&amp;label=Preview" alt="0.1.0-preview.1"></a> <a href="https://github.com/Therealwh/Shotbeam/releases"><img src="https://img.shields.io/github/downloads/Therealwh/Shotbeam/total" alt="GitHub downloads"></a></p>

Shotbeam помогает снимать, размечать и хранить скриншоты для работы и игр. Оригиналы остаются в локальной библиотеке. Чтобы отправить снимок ссылкой, выберите его и запустите публикацию.

[Интерфейс](#интерфейс) · [Возможности](#возможности) · [Платформы](#платформы) · [Быстрый старт](#быстрый-старт) · [Приватность](#приватность) · [Документация](#документация) · [Выпуски и поддержка](#выпуски-и-поддержка)

## Интерфейс

![Редактор Shotbeam со стрелкой, кругом и номером на контурной иллюстрации](assets/screenshots/editor.png)

Редактор сохраняет пометки в проекте отдельно от исходного PNG.

| Библиотека | Настройки |
| --- | --- |
| ![Библиотека Shotbeam с двумя тестовыми снимками](assets/screenshots/library.png) | ![Настройки Shotbeam](assets/screenshots/settings.png) |

[Окно выбора источника Wayland](assets/screenshots/wayland-source-picker.png) в [тестовой сессии Sway](https://github.com/Therealwh/Shotbeam/actions/runs/46479648873).

## Возможности

| Сценарий | Что можно сделать |
| --- | --- |
| Захват | В Windows снимайте дисплей, окно или область, повторяйте область и меняйте горячие клавиши. |
| Редактирование | Добавляйте стрелки, фигуры, текст, выделение, размытие и пикселизацию. Обрезайте снимок, отменяйте правки и экспортируйте PNG, JPEG или WebP. |
| Библиотека | Открывайте недавние снимки в Quick Shelf, ищите по имени и тегам, используйте избранное и коллекции. |
| Игры | Снимайте по игровой клавише, просматривайте снимки по игровым сессиям и сравнивайте два изображения. Включайте Frame Rewind отдельной командой, чтобы сохранить недавний кадр или ролик. |
| Распознавание текста | В Windows распознавайте текст локально, проверяйте предложенные маски и экспортируйте обработанную копию. |
| Публикация | Загружайте выбранные снимки на совместимый сервер. Добавляйте пароль или срок действия и отзывайте ссылки из библиотеки. |

## Платформы

| Платформа | Состояние |
| --- | --- |
| Windows x64 | Превью доступно для загрузки и проверено на Windows 10 с WebView2. |
| Linux x64 | В CI проходят сборка Ubuntu и автоматический захват X11 и Wayland. Проверки в графическом окружении продолжаются. |
| macOS | Сборка и тесты платформенного ядра проходят на macOS 15 в CI. Интерактивная проверка разрешений на запись экрана ещё не завершена. |

Требования и ограничения: [справка по платформам](docs/PLATFORMS.md).

## Быстрый старт

1. Установите [превью для Windows x64](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1).
2. Нажмите `Ctrl+Shift+S`, чтобы снять дисплей, или `Ctrl+Shift+W` для активного окна. Для фрагмента экрана выберите «Выделить область».
3. Откройте снимок в редакторе, добавьте пометки, затем скопируйте или экспортируйте результат.

В разделе «Настройки → Горячие клавиши» можно изменить сочетания. См. [справку по клавишам](docs/KEYBOARD_SHORTCUTS.md).

## Приватность

Снимки и проекты хранятся на устройстве. Публикация требует явной загрузки. OCR выполняется локально. Индексация, подтверждение масок и запуск Frame Rewind управляются отдельно. См. [справку по возможностям](docs/FEATURES.md) и [политику безопасности](SECURITY.md).

## Документация

- [Установка](docs/INSTALLATION.md)
- [Возможности](docs/FEATURES.md)
- [Горячие клавиши](docs/KEYBOARD_SHORTCUTS.md)
- [Платформы](docs/PLATFORMS.md)
- [Частые вопросы](docs/FAQ.md)
- [Сборка из исходников](apps/desktop/README.md)

## Выпуски и поддержка

Первое превью на GitHub включает NSIS для Windows x64, DMG для Apple Silicon, DEB и AppImage для Linux x64 и файл `SHA256SUMS.txt`. Установщики без цифровых подписей. Пакеты macOS и Linux экспериментальные. [Заметки и загрузки](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1) · [История изменений](CHANGELOG.md)

Для вопросов и отчётов о совместимости есть [страница поддержки](SUPPORT.md). Для разработки см. [правила участия](CONTRIBUTING.md).
