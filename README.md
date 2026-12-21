<div align="center">
<img src="docs/logo.png" width="100" alt="">

# Яндекс Музыка RS + F_ckCensor

Неофициальный клиент для Android, Windows x64 и Linux x64 с восстановлением каталога и заменой аудио.
</div>

## Android 8.0 и новее (arm64-v8a)

Скачайте [APK для Android](https://github.com/sqze4/yamusic-rs-fkc/releases/tag/v1.2.1-fkc.4).
[Архивы Windows и Linux](https://github.com/sqze4/yamusic-rs-fkc/releases/tag/v1.2.1-fkc.1) выходят отдельно.
Приложение «Музыка RS FKC»
устанавливается отдельно от yamusic-rs. Войдите в аккаунт и откройте **Профиль → Настройки → Без цензуры**.
После включения появится кнопка проверки списка со статусом и количеством замен.
Выбор локальных файлов для замены доступен только на компьютере.

Для сборки на Linux x64 нужны JDK 17, Android SDK (platforms 35, build-tools 35,
NDK 30.0.16248370), Rust stable и zip. Задайте `JAVA_HOME` и `ANDROID_HOME`, затем выполните

```sh
rustup target add aarch64-linux-android
bash tools/apk.sh
```

Результат сборки находится в `target/apk/yamusic-rs-fkc-arm64-v8a.apk`.
По умолчанию каждая сборка подписывается новым временным ключом. Для установки следующей
такой сборки придётся удалить предыдущую вместе с данными приложения. Для обновлений
с сохранением данных используйте один ключ с первой установки. Задайте переменные окружения
или секреты Actions `ANDROID_KEYSTORE` (base64), `ANDROID_KEYSTORE_PASSWORD` и
`ANDROID_KEY_ALIAS`. Для ротации добавьте `ANDROID_LINEAGE` и `ANDROID_NEXT_KEYSTORE` в base64,
а также `ANDROID_NEXT_PASSWORD`. Новый ключ имеет имя `release`. Android 8 использует исходную подпись.
Сборки веток и pull request используют временный ключ.
Для публикации Android увеличьте versionCode, обновите versionName в манифесте и добавьте
раздел в CHANGELOG.md. Тег должен совпадать с versionName с префиксом v, например `v1.2.1-fkc.4`.
Для релизного тега нужны оба ключа и цепочка подписей.

## Запуск на компьютере

В разделе **Releases** этого репозитория выберите архив для своей системы.
В разделе **Actions → Desktop** доступны промежуточные сборки. Артефакты Actions хранятся 7 дней.

| Система | Архив | Запуск после распаковки |
| --- | --- | --- |
| Windows x64 | `yamusic-rs-fkc-windows-x64.zip` | `yamusic-rs-fkc.exe` |
| Linux x64 | `yamusic-rs-fkc-linux-x64.tar.gz` | `./yamusic-rs-fkc` |

Закройте запущенный yamusic-rs, включая значок в трее. Обе версии используют один профиль.
Для авторизации следуйте подсказкам клиента. Для полных треков из каталога Яндекса требуется Плюс.

На Windows сборка не подписана. Если отсутствует MSVCP140.dll или VCRUNTIME140.dll, установите
[Visual C++ Redistributable x64](https://aka.ms/vc14/vc_redist.x64.exe).
На Linux нужны ALSA и системные библиотеки графического окружения. Для выбора локального файла нужен Zenity или KDialog.
При наличии XWayland клиент выбирает его автоматически. Для запуска через Wayland используйте
`YAMUSIC_NATIVE_WAYLAND=1 ./yamusic-rs-fkc`.

## Музыка

- Включите **Настройки → Без цензуры**. Клиент загружает список замен с GitHub и проверяет его каждые 10 минут. Проверку можно запустить вручную.
- Поиск дополняется исполнителями, альбомами и треками из базы. Доступность зависит от наполнения базы и доступности хранилищ.
- Откройте текст в плеере. При наличии LRC строки синхронизируются с музыкой.
- В меню трека выберите **Подменить трек**. Путь сохраняется на этом компьютере. Изменение действует со следующего запуска трека. Локальный файл имеет приоритет и работает независимо от переключателя базы.
- Чтобы отменить ручную подмену, выберите **Убрать подмену файла**. Сам файл останется на диске.

Проверка обновлений приложения по-прежнему показывает релизы исходного клиента. Установка поверх модификации отключена.
Сборки с интеграцией берите из Releases этого репозитория. База F_ckCensor обновляется отдельно.

## Сборка и выпуск

Требуются Rust stable от 1.95 и Cargo. Зависимости Linux перечислены в [сценарии сборки](.github/workflows/build.yml).
На Windows используйте Developer PowerShell для Visual Studio с инструментами C++ и Windows SDK.

- Linux — `cargo build --locked --profile fast -p yamusic-rs --bin yamusic-rs && bash tools/package-linux.sh`.
- Windows — `.\build-windows.ps1`.
- Тесты — `cargo test --locked --workspace --profile fast`.

После push в main, при открытии pull request и по ручному запуску GitHub Actions проверяет обе платформы.
Для выпуска Windows и Linux отправьте тег вида `desktop-v1.2.1-fkc.2`. Первая часть берётся из Cargo.toml, последнее число увеличивается для каждой сборки.
После успешных тестов и сборок workflow создаёт релиз с двумя архивами и SHA256SUMS.txt.
Не помещайте в репозиторий файлы профиля, журналы и токены.

## Происхождение

Основа — [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs/tree/d12d1c7d1ebe0c4cd3d1cb555e521e3bf3d9c3a6).
[Исходная документация](README.upstream.md) описывает оригинальный проект.
Формат замен — [S4YN3X/F_ckCensor](https://github.com/S4YN3X/F_ckCensor).
[База](https://github.com/fcensor-data/FkCensorData) загружается отдельно. Аудиофайлы в репозиторий не входят.

Код клиента распространяется по [GNU GPL 3.0](LICENSE). Copyright © 2026 Spolzer.
Шестерёнка в логотипе — логотип Rust от Rust Foundation, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
