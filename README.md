# FoxyXplorer — картографическое приложение для локальных задач

Работа с картами ozf2+ozf.map, геоданными gpx, plt, wpt, ms, kml, fit

📖 **[Руководство пользователя](docs/user-guide.md)**

<p align="center">
  <img src="docs/screenshots/Screen_1.png" width="32%" />
  <img src="docs/screenshots/Screen_2.png" width="32%" />
  <img src="docs/screenshots/Screen_3.png" width="32%" />
</p>

- Загрузка отдельных карт и комплектов целиком в один клик, включая сетки привязки и метки Wikimapia

- Чтение-запись: gpx, plt, ms, kml, wpt (c append); FIT Activity/Course (импорт), FIT Course (экспорт одного трека с точками маршрута)

- Редактирование свойств треков и точек

- Редактирование треков, рисование треков

- Создание маршрутных точек по координатам и проецированием

- Инструменты для измерения

- Фильтрация по Дуглас-Пекер

- Поддержка OSM, Sentinel-2 Cloudless, ESRI World Imagery

- Дополнительный цветной слой высот Copernicus DEM GLO-30 с адаптивной легендой

- Независимая координатная сетка UTM (WGS 84) с автоматическим шагом

- Онлайн-слой Wikimapia

- Магнитное склонение для текущей локации (WMM2025)

- Встроенный [http сервер](docs/FoxyDrop.md) для загрузки треков по локальной сети с мобильных устройств

- Встроенный [ftp клиент](docs/FoxyUpload.md) для загрузки треков и точек на сервер

- [Модуль синхронизации состояния](docs/FoxySync.md) между координатором и ок

- Совместимость с Ози

- Буква-С-хак, время в wpt по координатам точек

- Сохранение, загрузка сессий

- Русский, английский интерфейс

- Linux (Appimage), Windows, MacOS

------------------------------------------------------

Писано с ИИ по методу "чистая комната"

Copyright (C) 2026 Grant Borodin

------------------------------------------------------

This program is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, version 3.

This program is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
GNU General Public License for more details.

You should have received a copy of the GNU General Public License
along with this program.  If not, see <https://www.gnu.org/licenses/>.

------------------------------------------------------

## Источники подложки

FoxyXplorer поддерживает три онлайн-источника подложки, переключаемых
в правой панели → «Карты». Помимо них, доступны локальные карты OZF2
из комплекта.

### OpenStreetMap (HOT)

- **URL:** `tile-a.openstreetmap.fr`
- **Лицензия:** данные — ODbL 1.0; тайлы — CC BY-SA 2.0
- **Атрибуция в приложении:** «© OpenStreetMap contributors, Tiles
  courtesy of Humanitarian OpenStreetMap Team»
- **Зум:** до z19

### Sentinel-2 cloudless

- **URL:** `tiles.maps.eox.at`
- **Источник данных:** мозаика Sentinel-2 L2A, подготовленная EOX IT Services GmbH
- **Лицензия:** CC BY 4.0
- **Атрибуция в приложении:** «Sentinel-2 cloudless by EOX IT Services GmbH
  (Contains modified Copernicus Sentinel data 2024) — CC BY 4.0»
- **Зум:** нативный максимум z14; при большем приближении используется
  программное увеличение (overzoom) тайлов z14
- **Ссылка:** https://cloudless.eox.at

### ESRI World Imagery

- **URL:** `server.arcgisonline.com`
- **Условия использования:** доступ через публичный REST-сервис ESRI
  без API-ключа. Автор проекта имеет бесплатный аккаунт ArcGIS Online.
- **Атрибуция в приложении:** «Sources: Esri, DigitalGlobe, GeoEye,
  i-cubed, USDA FSA, USGS, AEX, Getmapping, Aerogrid, IGN, IGP,
  swisstopo, and the GIS User Community»
- **Зум:** до z19; при большем приближении — overzoom тайлов z19
- **Некоммерческий характер:** FoxyXplorer не приносит дохода и создан
  для содействия поисковым работам. Использование не направлено на
  извлечение прибыли.

#### Дисклеймер по ESRI

Тайлы предоставляются «как есть». Автор приложения не гарантирует их
доступность, точность или актуальность и не несёт ответственности за
возможные перебои в работе сервиса ESRI. Доступность тайлов может
различаться по регионам и не гарантируется.

### Copernicus DEM GLO-30 (слой высот)

- **Источник:** Copernicus Digital Elevation Model (DEM), GLO-30 Public
- **Данные:** цифровая модель поверхности (DSM), около 30 м; возможны
  пропуски, а высоты могут включать деревья и здания
- **Хранение:** исходные числовые данные загружаются выборочно из
  Cloud Optimized GeoTIFF и кэшируются отдельно в `~/.cache/foxy/dem/glo30/…`
- **Атрибуция на карте:** «Copernicus DEM GLO-30 © DLR / Airbus — EU / ESA»;
  при включении поверх онлайн-подложки выводится отдельной строкой над
  атрибуцией выбранного источника
- **Лицензия и правовые условия:**
  https://dataspace.copernicus.eu/explore-data/data-collections/copernicus-contributing-missions/collections-description/COP-DEM

Обязательное уведомление для адаптированных данных Copernicus WorldDEM-30:

> produced using Copernicus WorldDEM-30 © DLR e.V. 2010-2014 and © Airbus
> Defence and Space GmbH 2014-2018 provided under COPERNICUS by the
> European Union and ESA; all rights reserved

Обязательное уведомление об ограничении ответственности:

> The organisations in charge of the Copernicus programme by law or by
> delegation do not incur any liability for any use of the Copernicus
> WorldDEM-30

Copernicus не является общественным достоянием. Использование данных
не подразумевает официального одобрения FoxyXplorer организациями
Copernicus, ЕС, ESA, DLR или Airbus. При распространении приложения
эти правовые сведения должны оставаться доступны пользователям.

### Wikimapia (векторный онлайн-слой)

- **Источник:** Wikimapia.org и участники проекта — https://wikimapia.org/
- **Доступ к данным:** официальный Wikimapia API (beta), `api.wikimapia.org`,
  по HTTPS; контуры, названия, адреса, описания и категории объектов.
- **Лицензия данных:** Creative Commons Attribution-ShareAlike 3.0 Unported
  (CC BY-SA 3.0) — https://creativecommons.org/licenses/by-sa/3.0/
- **Условия использования и политика конфиденциальности:**
  https://wikimapia.org/terms_reference.html
- **Документация API:** https://wikimapia.org/api/
- **Атрибуция в приложении:** «Wikimapia.org» и «CC BY-SA 3.0» при включённом онлайн-слое; ссылки на оригинальные страницы объектов доступны в контекстном меню и информационном окне. Геометрия проецируется в систему координат карты и отображается собственными средствами FoxyXplorer.
- **Условия доступа:** лицензия данных допускает коммерческое и некоммерческое использование при соблюдении её требований. Документация API предусматривает бесплатный некоммерческий доступ. В FoxyXplorer этот слой предназначен для некоммерческого использования; доступ регулируется условиями и лимитами API.
  Используется ключ приложения (если включён в сборку) либо личный ключ пользователя.
- **Хранение:** данные онлайн-слоя загружаются по мере просмотра карты и сохраняются локально в памяти и в JSON-кэше (`~/.cache/foxy/wikimapia/v1/` в Linux; системный каталог кэша на других платформах). Полные наборы полигонов и запрошенные описания считаются актуальными 14 дней; максимальный срок хранения 90 дней, общий объём до 500 МиБ. При отсутствии сети или исчерпании лимита API ранее сохранённые данные доступны с указанием давности устаревших данных. Кэш очищается автоматически, не содержит API-ключей и не включается в сессии. Массовой выгрузки базы и экспорта объектов онлайн-слоя нет. Фотографии и комментарии не сохраняются и не отображаются.
- **Конфиденциальность:** при работе слоя сервер Wikimapia получает границы запрашиваемой области карты, ключ API и язык интерфейса; при запросе подробностей - идентификатор объекта. Поисковые треки, путевые точки и сведения о поиске через этот модуль не передаются. Слой можно отключить. Личный API-ключ хранится в системном хранилище паролей.

При дальнейшем распространении данных Wikimapia необходимо сохранять указание
источника, ссылку на лицензию и предусмотренные ею сведения об изменениях.
При распространении производных данных применяется условие ShareAlike
(та же или допустимая совместимая лицензия). Лицензия данных Wikimapia не
заменяет лицензию GPLv3 на исходный код FoxyXplorer.

#### Дисклеймер по Wikimapia

Данные создаются участниками Wikimapia и предоставляются без гарантий полноты,
точности, актуальности или доступности сервиса. В поисково-спасательных работах
они служат дополнительным справочным источником и требуют независимой проверки.
FoxyXplorer не является официальным приложением Wikimapia; использование данных
не означает одобрения или поддержки приложения со стороны Wikimapia.

### Кэширование и нагрузка

Все тайлы кэшируются локально (диск и память), чтобы минимизировать
нагрузку на серверы провайдеров. Кэш разделён по источнику:
`~/.cache/foxy/osm/…`, `~/.cache/foxy/s2/…`, `~/.cache/foxy/esri/…`.

Автоматическая очистка: старше 90 дней или при превышении 2 ГБ.
