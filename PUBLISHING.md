# Выпуски Belyash music player

Исходники и готовые версии находятся в [liluzaGD/Belyash-MP](https://github.com/liluzaGD/Belyash-MP). Основная ветка — `main`.

[Скачать последний установщик для Windows x64](https://github.com/liluzaGD/Belyash-MP/releases/latest/download/Belyash-MP-Setup.exe) · [Все выпуски](https://github.com/liluzaGD/Belyash-MP/releases)

## Подготовка версии

1. Укажи номер в секции `[package]` файла `Cargo.toml`. Для первого выпуска `v1.0` это `1.0.0`. Для следующего исправления используй `1.0.1`, для следующего функционального обновления — `1.1.0`.
2. Выполни `cargo check`, чтобы обновить `Cargo.lock`. Проверь изменения с помощью `git diff` и `git status`. Оставь папки `target`, `dist`, данные VK, ключи и локальные настройки за пределами коммита.
3. Отправь изменения в `main`. В GitHub Desktop это **Commit to main → Push origin**. Убедись, что на GitHub открывается именно тот коммит, который нужно собрать.

Сборка сокращает нулевую третью часть номера. Например, `1.1.0` получает тег `v1.1`, а `1.1.1` — `v1.1.1`. При проверке обновлений плеер понимает оба формата.

## Сборка в GitHub Actions

1. Открой [Build Belyash MP release](https://github.com/liluzaGD/Belyash-MP/actions/workflows/release.yml).
2. Нажми **Run workflow**, выбери `main` и подтверди запуск.
3. Дождись зелёной отметки. GitHub выполнит тесты, соберёт плеер и установщик для Windows x64, проверит установку и создаст черновик выпуска. Адрес репозитория встраивается при сборке.
4. В разделе **Releases** открой черновик. Проверь тег, название, описание изменений и единственное вложение **Belyash-MP-Setup.exe**. Все файлы плеера включены в этот установщик. Архивы исходников GitHub добавляет автоматически.
5. Для стабильной версии отключи **Set as a pre-release**, выбери **Set as the latest release** и нажми **Publish release**.
6. Проверь [прямую ссылку](https://github.com/liluzaGD/Belyash-MP/releases/latest/download/Belyash-MP-Setup.exe) в браузере без авторизации. В предыдущей версии плеера открой **Настройки → Проверить обновления**.

Изменения в `main` и черновики не вызывают уведомления об обновлении. Для исправления уже опубликованной версии выпусти новый тег с большим номером.

## Локальная сборка

Понадобятся Windows x64, Rust stable MSVC, Visual Studio Build Tools с C++, Windows SDK с `fxc.exe`, Node.js и PowerShell 7. Выполни в папке проекта следующие команды.

```powershell
cargo test --locked
node --test tests/playback.test.cjs
./scripts/Build-Release.ps1 -Repository liluzaGD/Belyash-MP
./scripts/Test-Installer.ps1
```

В папке `dist/<тег>` появятся установщик, контрольный архив для тестов и файл SHA-256. В обычный выпуск загрузи только **Belyash-MP-Setup.exe**. Для публикации вручную открой **Releases → Draft a new release** и выбери тег на коммите сборки. Не запускай Actions для того же номера повторно.

Для отдельного варианта с загрузкой файлов из GitHub предусмотрен параметр `-WebInstaller`. В этом режиме к выпуску обязательно прикрепи также `Belyash-MP-win-x64.zip` из той же сборки. Веб-установщик проверяет SHA-256 архива.

Сборка проверяет контрольные суммы пакетов и цифровые подписи поставщиков Inno Setup и Microsoft WebView2. Сам установщик Belyash MP пока без подписи издателя. Windows может предупредить об этом.

## Возможные проблемы

- **Кнопки Run workflow нет.** Проверь, что файл сборки есть в основной ветке и GitHub Actions разрешены.
- **Сборка остановилась.** Открой запуск в Actions и разверни шаг с ошибкой. Проверь, есть ли черновик с таким же тегом.
- **Ошибка 404.** Проверь доступность репозитория, тег, статус публикации и точное имя файла установщика.
- **Нет предложения обновиться.** Убедись, что новый выпуск помечен как стабильный и последний, а его номер больше установленного.

Подробнее о [запуске Actions](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow), [публикации релиза](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository) и [прямой ссылке на файл](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases) читай в документации GitHub.
