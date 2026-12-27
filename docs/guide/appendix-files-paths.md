# Форматы файлов, папки и кэши

## Форматы геоданных

| Формат              | Чтение        | Запись                                  |
| ------------------- | ------------- | --------------------------------------- |
| GPX                 | да            | да                                      |
| PLT                 | да            | да                                      |
| WPT                 | да            | да (с добавлением)                      |
| MS                  | да            | да                                      |
| KML                 | да            | да                                      |
| FIT Activity/Course | импорт        | —                                       |
| FIT Course          | —             | экспорт одного трека с точками маршрута |
| TRK                 | только чтение | —                                       |

## Карты

- **Ozf2**: растровые карты ozf2 + файл ozf.map
- **Garmin IMG**: классический формат, с TYP и без него. Заблокированные карты (NT/GMP) не поддерживаются.

## Папки и кэши

### Настройки и сессии

| ОС      | Путь                                   |
| ------- | -------------------------------------- |
| Linux   | `~/.config/foxy/`                      |
| Windows | `C:\Users\<имя>\AppData\Roaming\foxy\` |
| macOS   | `~/Library/Application Support/foxy/`  |

### Кэш онлайн-карт

| ОС      | Путь                                         |
| ------- | -------------------------------------------- |
| Linux   | `~/.cache/foxy/osm/`, `otm/`, `s2/`, `esri/` |
| Windows | `C:\Users\<user>\AppData\Local\foxy\...`     |
| macOS   | `/Users/<user>/Library/Caches/foxy/...`      |

Кэш высот DEM: `~/.cache/foxy/dem/glo30` (Linux); на Windows —
`C:\Users\<имя>\AppData\Local\foxy\dem\glo30`, на macOS —
`~/Library/Caches/foxy/dem/glo30`

Кэш очищается автоматически: файлы старше 90 дней или суммарно более 2 ГиБ.