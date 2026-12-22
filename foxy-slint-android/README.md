# FoxyXplorer Slint Android A6.6d

## Рабочая папка, настройки IMG и онлайн-карта

Используйте прежние SDK/NDK и JDK (см. Linux host setup). Для IMG рекомендуется
оптимизированная сборка с прежним ключом:

```sh
env CARGO_APK_RELEASE_KEYSTORE="$HOME/.android/debug.keystore" CARGO_APK_RELEASE_KEYSTORE_PASSWORD=android cargo apk2 run --release --target aarch64-linux-android --lib
```

При первом запуске открываются настройки. Укажите рабочую папку
`Documents/Foxyxplorer` («Документы» / My Documents). Если папка уже существует,
откройте именно её и нажмите «Использовать эту папку». Если её ещё нет,
можно выбрать `Documents` и подтвердить доступ: приложение создаст подпапку
Foxyxplorer и предложит подтвердить доступ именно к ней. Родительская папка
не сохраняется в постоянном разрешении. Допустимо создать папку и штатным
файловым менеджером, затем выбрать её. Регистр букв имени Foxyxplorer неважен.

Android не разрешает без участия пользователя создать произвольную общую
папку при установке приложения. Используется стандартный SAF с постоянным
разрешением на чтение и запись выбранного дерева (не доступ ко всему накопителю).
Выбор папки можно отменить и пользоваться онлайн-картой; впоследствии подключить
папку в настройках. Если разрешение отозвано, повторно укажите ту же папку.

Положите IMG и распакованные комплекты непосредственно внутрь рабочей папки:

```
Documents/Foxyxplorer/
    RU-SFO-LizaAlert.img
    2026-12-20_Kit/
        ...
```

Верхняя панель высотой 40 логических пикселей содержит кнопки 36×36
без текстовых подписей: слева «Скачать комплект» (cloud-download),
«Открыть комплект» (map), «Геоданные» (file-input); справа «Открыть сессию»
(folder-open), «Сохранить сессию» (save), «Очистить сессию» (eraser)
«FoxySync» (folder-sync), «FoxyDrop» (download) и «Настройки» (settings).
Панель находится за пределами области карты.
В настройках выбираются IMG и рабочая папка.
В списке выбора IMG отображаются только файлы .img из рабочей папки; в списке
комплектов — её непосредственные подпапки. Повторного запроса разрешения
Android нет. «Отключить» убирает IMG из настроек, не удаляя исходный файл.
Настройки сохраняются после успешного выбора, закрытие экрана не отменяет их.
При смене рабочей папки снимается настройка IMG из прежней папки, но уже
импортированный комплект остаётся доступен до выбора нового.

При каждом запуске настроенная IMG открывается автоматически, если доступна.
Без IMG и без выбранной карты комплекта по умолчанию работает онлайн-подложка
ESRI World Imagery. Используется общий рабочий XYZ-загрузчик настольной
версии с кешированием, ограничением запросов и повторами временных ошибок.
Скачиваются тайлы активной онлайн-карты в видимой области; при работе с
локальной картой онлайн-загрузка приостанавливается. При ошибке IMG сохраняется
её настройка: можно восстановить файл или выбрать другой.

## Загрузка комплектов по HTTPS и проверка FTP (A5.10)

Нажмите cloud-download и введите имя комплекта или ссылку на его папку
на maps.lizaalert.ru. Выберите состав:
- минимальный: корневые позиции 1–3;
- максимальный: позиции 1–7 включительно (включая Garmin).

В обоих случаях архивы распаковываются общим загрузчиком; создаётся пустая
рабочая папка 10-Tracks. Позиции 8 и выше, включая печатные материалы,
не скачиваются. Временная загрузка ведётся в закрытой папке приложения.
Только после завершения она публикуется в Documents/Foxyxplorer через SAF,
затем комплект открывается обычным мобильным загрузчиком. Существующий
одноимённый комплект не заменяется. При сетевой ошибке или отмене до
публикации текущая сессия и общая папка остаются неизменными. На время
передачи нужно место для полной временной копии, общей папки и приватных
карт. Скрытые временные папки .foxy-download-* могут остаться после
аварийного завершения; при отсутствии активной загрузки их можно удалить
файловым менеджером.

В Настройки → FTP-профиль доступны сервер, порт, логин и пароль. Профиль
шифруется AES-GCM ключом Android Keystore, не попадает в JSON настроек и
файлы сессий. FTP не шифрует сетевой обмен. При настроенном профиле
в диалоге HTTPS можно включить проверку FTP: после HTTPS проверяется
одноимённая удалённая папка, количество PLT/WPT и соответствие сетки привязки.
Ошибка FTP не отменяет успешно скачанный комплект.
После проверки FTP предлагается загрузить найденные PLT/WPT. Если сетки
отличаются или не проверены, скачивание заблокировано; если на FTP нет сетки,
выводится предупреждение и требуется осознанное подтверждение.

## Геоданные с FTP (A5.11)

Для текущего комплекта нажмите кнопку «Геоданные» и выберите «С FTP».
Если FTP-профиль не настроен, по этой кнопке сразу открывается обычный
локальный список. При включённой проверке FTP в диалоге HTTPS запрос на
скачивание появляется также после успешного открытия нового комплекта.
Восстановление сессии не запускает проверку или скачивание автоматически.

Папка на сервере определяется по имени текущего комплекта. Десктопный сервис
повторно проверяет список файлов и сетку до и после скачивания. После получения
всех файлов они сохраняются через SAF в 10-Tracks исходного комплекта в
Documents/Foxyxplorer (папка создаётся при необходимости). Существующие файлы
не заменяются: при совпадении имени добавляется суффикс (1), (2) и т. д.
До завершения сетевой операции общая папка не изменяется. При ошибке
публикации удаляются только новые документы текущей операции.
После сохранения предлагается импортировать именно новые файлы в текущую
сессию; отказ оставляет их в 10-Tracks. Позже они доступны обычным локальным
импортом. Действуют прежние пределы импорта (512 файлов, 64 МиБ на файл,
256 МиБ на пакет); более крупный пакет можно импортировать частями.
Отмена скачивания не запускает импорт. При аварийном завершении процесса
в момент записи через SAF возможны оставшиеся временные файлы
foxy-ftp-*.tmp или уже опубликованные файлы, их нужно проверить перед повтором.

## Комплект и мобильная сессия

«Комплект» открывает список папок в Foxyxplorer. При выборе Android копирует
только нужные файлы в новую приватную папку приложения:
калибровки MAP, OZF2, GPX, Wiki WPT и 3-Points.zip. Сканируются корень,
Maps/Data и вложенные каталоги Maps/Data на уровне 5, 6, 7 и аналогичных.
Обычные рабочие треки, файлы 2OK и печатные карты игнорируются.
Это разовая локальная копия с отображением прогресса; для нового комплекта
требуется свободное место как для его карт, так и для предыдущего комплекта
до успешного переключения. Исходники остаются нетронутыми. Повторный выбор
папки перечитывает её актуальное содержимое.

Применяются общие загрузчики local_kit, local_raster, wiki и kit_points.
Сетка и Wiki остаются при смене подложки. При новом комплекте выбирается
первая карта комплекта, если она есть. Для комплекта без растровых карт
используется IMG или ESRI.

Настройки хранятся отдельно в приватном `mobile-settings.json`, а текущий
комплект, подложка и камера — в `mobile-session.json`. Старые сессии A5.2
продолжают открываться; ранее выбранную IMG нужно один раз указать в новых
настройках. При восстановлении комплекта восстанавливается выбранный
доступный слой; без комплекта также запоминается выбранная подложка.
При первом запуске или очистке по умолчанию IMG, а при её отсутствии — ESRI.
Старый снимок комплекта удаляется только после успешной записи новой сессии.
При ошибке загрузки новая копия удаляется, исходные файлы не меняются.
Загрузка комплекта с сервера ещё не включена: сохранять скачанные файлы
в выбранное дерево можно будет через тот же SAF, без упаковки в ZIP.

## Именованные сессии

«Сохранить сессию» предлагает только имя (по умолчанию — имя ранее
сохранённой/открытой сессии или папки комплекта). Расширение `.foxy`
добавляется автоматически. Файл сохраняется непосредственно в выбранной
рабочей папке Foxyxplorer через SAF. При совпадении имени запрашивается
подтверждение замены. Новый файл сначала записывается под временным
именем, затем публикуется; существующий файл остаётся под резервным
именем до завершения замены. При прерывании между операциями
переименования резервная сессия может остаться в рабочей папке
с отметкой backup и доступна в обычном списке сессий.

Начиная с A6.2 используется общий с десктопом формат .foxy v4:
компактный MessagePack с заголовком FOXYSES. В нём сохраняются название
комплекта, подложка (имя карты комплекта), положение камеры, треки, точки,
полигоны и окружности, их свойства, видимость, сетка привязки и Wiki-метки,
параметры слоёв и раскраски. Сами растровые карты, API-ключи, FTP-пароли,
SAF-разрешения и кэши не входят в сессию. Размер файла на Android ограничен
512 МиБ; также действуют лимиты снимка геоданных.

«Открыть сессию» показывает .foxy и старые .foxy-mobile из рабочей папки.
Комплект ищется по точному имени. При отсутствии комплекта создаётся
приватная рабочая копия без карт, в которую восстанавливаются геоданные
и встроенные слои. Для загрузки/сохранения файлов в 10-Tracks и сетевых
сервисов нужен настоящий комплект с разрешением SAF. При появлении
комплекта можно снова открыть именованную сессию. Если сохранённая
подложка недоступна, используется доступная подложка с сообщением.
Загрузка не импортирует исходники заново; восстанавливается сохранённый
снимок. Поиск, группировка и позиция списков сбрасываются.

«Очистить сессию» после подтверждения закрывает комплект, треки, точки,
сетку и Wiki. Сохраняет настройку IMG и рабочей папки. Устанавливает
центр 55.016576 82.946311, масштаб 13 и подложку IMG при её наличии,
иначе ESRI. Отдельно сохранённые сессии и исходники остаются на месте.
Именованная сессия не перезаписывается автоматически: существующее
автосохранение в приватной папке продолжает запоминать текущие данные.

## Ручная загрузка геоданных

Кнопка «Геоданные» доступна только при открытом комплекте. На обновлении
с A5.3 один раз заново выберите текущий комплект: старый формат сессии
не запоминает документ SAF исходной папки. Диалог открывается в `10-Tracks`
именно подключённого комплекта. Папки (включая `2OK`) идут перед файлами.
Переходите в них нажатием на имя, возвращайтесь строкой «На уровень выше».
Подняться выше 10-Tracks нельзя; новых запросов разрешения при действующем
доступе нет.
Поддерживаются GPX, PLT, WPT, KML/KLM, FIT, TRK и MS. Фильтр «Все форматы»
или отдельное расширение (без учёта регистра) относится только к файлам.
Папки и переход на уровень выше всегда доступны. Фильтр сохраняется
при переходах между папками в пределах одного диалога. «Выбрать все»
отмечает все файлы текущей папки, соответствующие фильтру, включая строки
за пределами видимой области прокрутки, но без рекурсивного обхода папок.
Когда все эти файлы отмечены, «Снять выбор» отменяет только их отметки.
Отметки из других папок или скрытых другими фильтрами файлов сохраняются.
Строка состояния показывает число отметок среди отображаемых файлов
и общее число выбранных. Если массовое выделение превысит 512 файлов,
оно отклоняется целиком с предложением уточнить фильтр или выбор.
«Загрузить (N)» показывает общее число выбранных файлов и импортирует
их все, в том числе скрытые фильтром. Новый диалог начинается со всеми
форматами и без отметок;
отмена (в том числе системной кнопкой Назад) не меняет сессию. Известный файл сетки исключён из списка; копию сетки под другим именем
распознаём при импорте по узлам. Остальные файлы GPX обрабатываются как обычно.

Android копирует только выбранные файлы во временную приватную папку, а
фоновый Rust-импорт использует общие типы и парсеры настольной версии.
Исходные файлы остаются нетронутыми. На карте видны линии, многоугольники
и подписи путевых точек независимо от выбранной подложки. Повторный выбор
файла добавляет независимые копии объектов с новыми ID. Ошибка разбора
не затрагивает уже загруженные объекты. Источник — относительный путь от
10-Tracks, а идентификаторы объектов уникальны независимо от источника. Временная копия
сохраняет вложенную структуру. Не более 32 уровней вложенности и 3072 байт
в относительном пути. Перед копированием проверяется принадлежность
каждого выбранного файла исходному дереву комплекта. Независимые успешно прочитанные файлы добавляются даже при
ошибке разбора другого файла. Для ограничения использования памяти:
до 512 файлов за выбор, 64 МиБ на один файл, 256 МиБ на пакет,
2 млн вершин и точек и 4096 записей импорта на комплект.

Декодированные данные сохраняются в приватном `mobile-geodata.msgpack`
вместе с копией комплекта; при перезапуске восстанавливается именно этот
снимок, а не исходные файлы. Новые файлы в 10-Tracks автоматически не
загружаются. При повторном выборе того же комплекта его вручную импортированные
данные сохраняются, при выборе другого — сбрасываются. При ошибке чтения
или записи снимка отображается сообщение. При смене рабочей папки загрузка
геоданных из первоначальной папки недоступна до её повторного подключения
или выбора комплекта из новой рабочей папки.

## Плавающие списки карт, треков и точек

Поверх карты всегда доступен раздел «Карты». При открытом комплекте
появляются также свёрнутые разделы «Треки» и «Точки». Нажатие на заголовок
разворачивает один список, остальные сворачиваются. Когда все разделы
свёрнуты, панель автоматически уходит за правый край карты: видны только
иконки и счётчики с запасом на три цифры (для больших чисел ширина
увеличивается). Нажатие на любой заголовок выдвигает панель в прежнюю
развёрнутую позицию с анимацией 180 мс и открывает выбранный список.
В свёрнутом виде панель можно перемещать вертикально вдоль правого края,
в развёрнутом — как прежде, перетаскиванием за заголовки. В заголовках иконки map, audio-waveform
и layout-grid-circles из десктопной версии и количество объектов в скобках;
у раскрытых треков и точек общий глаз, поиск и три кнопки группировки
находятся в той же строке высотой 42 логических пикселя. Отдельной ручки
перетаскивания нет. Сдвиг от 6 логических пикселей становится перетаскиванием,
включая начало жеста на кнопках и неактивном поле поиска, без выполнения
команды кнопки. Короткое нажатие выполняет обычное действие. При фокусе
поля поиска его собственные жесты редактируют текст (перемещать панель
можно за другие элементы заголовка). При выборе карты в списке (порядок IMG,
карты комплекта, онлайн-карта, с иконками категорий как на десктопе)
раздел карт сворачивается и восстанавливает ранее раскрытый список треков
или точек, если он был. Если карты были открыты из полностью свёрнутого
состояния, панель снова уходит за правый край. Выбранная карта подсвечивается. Ширина ограничена
экраном, высота — всей доступной областью карты с учётом атрибуции и
служебных сообщений. Короткие списки занимают только необходимое место.
Строки имеют увеличенные зоны нажатия; длинный список прокручивается пальцем.
На узком экране данные объекта помещаются под его именем. У трека указаны
число точек и длина; у путевой точки — координаты и локальная дата/время,
если они есть. Цвет соответствует цвету объекта.

Поиск по имени, плоская группировка, даты, тип транспорта (треки) и категории
(точки) используют те же функции и CSV-справочник, что и настольная версия.
Фильтр и папки — исключительно представление списка: они не скрывают
геометрию, не создают объектов или файлов. По умолчанию список плоский.
Папки сворачиваются независимо от их видимости. Заголовок списка и каждая
папка содержат общий глаз: если часть объектов скрыта, он показывает все;
если все видны — скрывает все. Действие общего глаза охватывает весь
соответствующий список или папку, а не только результаты поиска. Wiki и
сетка не входят в обычный список точек.

Видимость хранится по идентификаторам в `mobile-session.json`: геометрия
не записывается заново при каждом нажатии глаза. При изменении видимости
точки обновляются только её подписи; для треков новая геометрия готовится
на фоне. Пока она готовится, прежние тайлы треков убираются с карты, чтобы
скрытый трек не оставался видимым; быстрые последовательные нажатия
не устанавливают запоздавшие результаты. Перезапуск восстанавливает
видимость; списки вновь свёрнуты. Старый снимок A5.4 открывается без
повторного импорта. При повторном импорте файла создаются его новые
объекты, видимые по умолчанию, сохраняя прежние. При смене комплекта прочие
состояния и видимость предыдущих объектов не переносятся.

Приём/обмен FoxyDrop/FoxySync будут реализованы отдельно, с сохранением
ограничений SAF. Папки 10-Tracks и 10-Tracks/2OK уже доступны для ручного
импорта поддерживаемых геоданных; сетевой обмен и автоматический импорт
не включены. Снимки предыдущих версий с именами файлов без подпапок
восстанавливаются без миграции.

### Ручная проверка A5.9

1. Открыть комплект, загрузить геоданные, скрыть часть треков/точек, выбрать
   карту и участок. Сохранить под именем A: в Foxyxplorer появился A.foxy.
2. Изменить геоданные, видимость, подложку и камеру, сохранить B.
   Открывать A и B из списка: восстанавливаются разные снимки и видимость,
   статистика треков правильная, объекты не дублируются.
3. Подтвердить очистку: комплект, все объекты, сетка и Wiki исчезают, центр
   55.016576 82.946311, IMG остаётся настроенным (без IMG — ESRI).
   Открыть A: весь сохранённый комплект и объекты восстанавливаются.
4. Сохранить сессию другого комплекта и переключаться между сессиями:
   ручной импорт идёт из 10-Tracks соответствующего комплекта.
5. Сохранить и открыть сессию без комплекта, проверить слой и камеру.
6. Отменить сохранение, замену, открытие и очистку; проверить недопустимое
   имя. Повторно сохранить под тем же именем после подтверждения:
   открывается новая версия. Старый файл не изменяется при отказе.
7. Проверить повреждённый файл и сессию отсутствующего комплекта
   (не открытого в текущем сеансе): текущие данные остаются.
8. Перезапустить приложение после открытия сессии и после очистки:
   автосохранение работает как прежде, именованные файлы остаются.

### Ручная проверка A5.8

1. Открыть импорт, убедиться, что «Все форматы» показывает все поддерживаемые
   файлы, затем выбрать GPX, PLT, WPT и другой формат. Папки остаются видимыми,
   включая при нулевом количестве файлов подходящего типа.
2. «Выбрать все» отмечает только файлы текущей папки под текущим фильтром.
   Нажать «Снять выбор», проверить отмену только этих отметок.
3. Отметить файлы под одним фильтром, сменить фильтр и отметить другие.
   Перейти в подпапку, выбрать файлы и вернуться. Фильтр и отметки сохраняются;
   «Загрузить (N)» учитывает все отмеченные файлы.
4. Проверить отмену диалога, обычный импорт, отсутствие импорта вложенных
   файлов при выборе всех файлов родительской папки.
5. Все разделы свёрнуты: у правого края только иконки и счётчики.
   Нажать на любой из них — панель выезжает и открывает список.
   Повторное нажатие на раскрытый заголовок прячет панель.
6. Выбрать карту из скрытого состояния — панель снова скрыта.
   Выбрать карту из раскрытых треков/точек — возвращается соответствующий список.
7. Проверить вертикальное перемещение скрытой панели, обычное перемещение
   раскрытой, сохранение её горизонтального положения после закрытия/открытия,
   и обе ориентации (в том числе без комплекта).

### Ручная проверка A5.7

1. Верхняя панель 40px с кнопками 36×36, размер зависит от системной
   плотности экрана. Высота заголовков плавающей панели прежняя.
2. Проверить иконки и счётчики трёх разделов, одну строку управления
   раскрытых треков и точек, доступность общего глаза и трёх группировок.
3. Перетаскивать за иконку, счётчик, пустую часть заголовка, кнопки и
   неактивное поле поиска; при сдвиге не должно быть раскрытия, смены
   группировки, видимости или вызова клавиатуры.
4. Нажать на поле поиска, ввести запрос, изменить курсор/выделение текста,
   проверить закрытие клавиатуры, смену раздела и дальнейшее перетаскивание.
5. Проверить восстановление предыдущего раскрытого списка при выборе карты,
   прокрутку списков и поворот экрана. Геоданные и настройки сохранены.

### Ручная проверка A5.6

1. Проверить верхнюю панель с тремя кнопками, отсутствие старого, отсутствие старого
   переключателя слоёв, корректность карты при панорамировании и масштабировании.
2. Без комплекта раздел «Карты» доступен; после открытия комплекта
   под ним появляются треки и точки. Проверить иконки и выбор IMG/OZF/ESRI.
3. Развернуть треки, открыть карты и выбрать подложку: снова раскрыты треки.
   Повторить с точками, затем со всеми свёрнутыми списками.
4. Проверить максимальную высоту длинных списков, прокрутку и перетаскивание
   панели в обеих ориентациях. Короткие списки остаются компактными.
5. В импорте открыть подпапку, отметить файл, вернуться и отметить файл
   в корне и в 2OK. Общее число отметок сохраняется. Проверить отмену.
6. Загрузить файлы с одинаковым именем в разных папках, повторить загрузку
   одного: добавлена независимая копия. Сетка не импортируется, исходники целы.
7. Перезапустить приложение и проверить восстановление объектов и слоя,
   включая ранее загруженные файлы из корня 10-Tracks.
8. Открыть другой комплект: навигация ограничивается его 10-Tracks,
   объекты прежнего комплекта не появляются.

### Ручная проверка A5.5

1. Без комплекта списков треков и точек нет. При открытии комплекта они появляются
   свёрнутыми с правильным числом объектов. После импорта число обновляется.
2. Развернуть треки, затем точки: второй список всегда свёрнут.
   Перетащить окно за любой заголовок; область карты не изменяется.
3. Проверить прокрутку длинного списка, поиск по имени, переход между
   портретной и альбомной ориентацией.
4. По одному скрывать и показывать треки и точки. Подложка, сетка и Wiki
   не меняются. При быстрых нажатиях итоговая видимость соответствует глазам.
5. Скрыть часть объектов, затем использовать общий глаз: все видны.
   Следующее нажатие скрывает все. Проверить независимость списков.
6. Переключить три режима группировки и проверить сворачивание папок,
   совместную видимость объектов папки, поиск по её содержимому.
7. Перезапустить приложение со скрытыми объектами: они остаются скрытыми.
   Показать их снова и перезапустить: видимость сохранена.
8. Повторно открыть тот же комплект, затем другой. В первом случае
   видимость прежних объектов сохранена; у нового комплекта нет старых
   объектов/папок. Исходные файлы остались неизменными.

### Ручная проверка A5.4

1. Без комплекта кнопка «Геоданные» недоступна. После открытия комплекта
   треки из 10-Tracks не появляются сами.
2. Открыть список, отметить два или более файлов разных типов, загрузить:
   объекты появились на карте; формат/цвета прочитаны общим импортёром.
3. Проверить отмену, отсутствие файлов и невозможность выбора из другой папки.
4. Повторно выбрать загруженный файл: новые объекты добавлены, прежние сохранены.
   Загрузить исправный и повреждённый файл одновременно: исправный добавлен,
   ошибка отображается, прежние объекты повреждённого файла сохранены.
5. Переключать подложки, масштабировать и панорамировать: слой геоданных
   следует за картой; сетка и Wiki остаются.
6. Перезапустить приложение и проверить восстановление импортированных
   объектов. Добавить новый файл в 10-Tracks до перезапуска: он не
   загружается до явного выбора.
7. Повторно выбрать текущий комплект и затем другой: в первом случае
   геоданные сохранены, во втором исчезли. Исходные файлы не изменились.

### Ручная проверка рабочего пространства (A5.3)

1. На новом запуске отменить выбор рабочей папки: должна быть доступна ESRI.
   Открыть настройки повторно; выбрать существующую Foxyxplorer. Для пустого
   хранилища отдельно проверить создание в Documents и подтверждение дочерней папки.
2. Выбрать IMG из рабочей папки, закрыть настройки. IMG начинает работать.
   Перезапустить приложение: без повторного выбора должна открыться IMG.
3. Отключить IMG, проверить ESRI; после перезапуска IMG остаётся отключённой.
   Повторно указать другую IMG. При удалении файла снаружи должна отобразиться
   ошибка восстановления и работать доступная подложка.
4. Нажать «Комплект», выбрать папку, проверить карты, сетку, Wiki. После
   перезапуска проверить восстановление сессии. Отмена выбора или неправильная
   папка не должны менять прежний комплект. Проверить выбор карты из списка.
5. Проверить переключение с ESRI на IMG/OZF2 и обратно; проверить загрузку
   тайлов после временного отсутствия интернета.
6. Отозвать разрешение папки, повторно указать её. Проверить поворот экрана,
   прокрутку настроек, понятность обеих кнопок.

Для диагностики используйте logcat с метками `[android-kit]`, `[android-img]`,
`[android-mobile]` и `[desktop-tiles]`.

## История экспериментов A1–A5.1

Ниже сохранены предыдущие инструкции для справки. Тестовые элементы интерфейса
A1–A4, синтетическая геометрия и автотесты с A5.2 не запускаются.

## Открытие локальной карты Garmin IMG

Для первой проверки нужны ARM64-устройство, JDK и инструменты из раздела
[Linux host setup](#linux-host-setup). Используйте cargo-apk2 с поддержкой
`java_sources`. В каталоге `foxy-slint-android` выполните

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

Для оценки скорости отрисовки используйте оптимизированную сборку по инструкции A3.1.

1. Поместите в «Загрузки» локальную карту `.img`, которая открывается в настольной версии.
   Импорт XYZ и геоданных для этого не требуется. Можно отключить интернет.
2. Нажмите «Открыть IMG». Выберите карту в системном диалоге. После первого
   кадра проверьте имя файла, изображение, число объектов и кириллицу подписей
   при приближении. Время над картой относится к отрисовке кадра.
3. Проверьте сдвиг, масштаб двумя пальцами и кнопками, поворот экрана и «Сброс».
   «Сброс» возвращает к полному охвату карты.
4. Отмените повторный выбор и попробуйте открыть повреждённый файл.
   В обоих случаях предыдущая карта должна остаться доступной.
5. Откройте вторую карту, затем нажмите «К XYZ». Должен восстановиться
   прежний вид XYZ с его геоданными. Диагностика IMG в logcat помечена
   `[android-img]`.

Системный диалог предоставляет доступ на чтение к выбранному файлу.
Нужен обычный файл с произвольным доступом. Потоки из облачных хранилищ
не поддерживаются. Выбор действует до закрытия карты или завершения приложения.
В режиме IMG тестовая геометрия XYZ и сценарии A4 скрыты.

`FoxyActivity.java` и `src/document.rs` отвечают за Android. На границу общего
загрузчика передаются открытый `std::fs::File` и отображаемое имя. Декодирование
выполняет `garminimg`, кадры строит `foxy-services::garmin_render`.
Ограничения формата те же, что на настольном компьютере.

## A1 — initial smoke test

An isolated Android smoke test. No map data, network access, production settings,
file permissions, or changes to the desktop crates. Slint stays pinned to 1.19.1.
A1 checks APK packaging, NativeActivity, fonts, touch, surface size and DPI.
It is not a map performance benchmark.

## Linux host setup

Install Android SDK Platform 36, Build-Tools, Platform-Tools, and NDK r30
(30.0.16248370) via the Android SDK Manager. Use a JDK (e.g. Android Studio's jbr).
The prebuilt Skia for Slint 1.19.1 requires NDK r30 or newer.

Adapt the SDK and JDK paths to your installation:

```sh
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_ROOT="$ANDROID_HOME/ndk/30.0.16248370"
export PATH="$ANDROID_HOME/platform-tools:$PATH"
# If javac is not on PATH, set JAVA_HOME to your JDK directory.
rustup target add aarch64-linux-android
cargo install cargo-apk2 --locked
```

Enable USB debugging, connect an ARM64 Android device (API 24 or newer),
and approve the USB debugging prompt. Check `adb devices` and
`adb shell getprop ro.product.cpu.abilist`. A1 initially targets arm64-v8a.

## Build and launch

From this directory:

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

This is a debug APK; no release keystore is required. Commit the generated
Cargo.lock for reproducibility. A later performance experiment will use an
optimized build and the shared desktop map engine.

Check that the window appears, Cyrillic renders, both touch targets change
color, rotation updates the dimensions, and the app survives going to the
home screen and returning. A1.1 uses Window.safe-area-insets on all four
sides. Verify that neither the status bar nor the navigation bar overlaps
interactive content in portrait or landscape. The [android-a1] safe_insets_logical
line reports the logical insets whenever the dimensions, DPI, or insets change. If startup fails, collect crash output:

```sh
adb logcat -d -b crash
adb logcat -d -s slint RustStdout RustStderr AndroidRuntime
```

Slint Android setup: https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/

## A2: offline real XYZ basemap

A2 replaces the smoke-test screen with an offline map. It reuses `map.rs` and
`tile_cache.rs` from `foxy-slint/src` directly, including physical-pixel edge
rounding, background PNG/JPEG decoding and the bounded desktop LRU. The Android
APK does not request INTERNET permission and the cache worker is offline.
The map initially uses the desktop test centre (55.518843, 59.587983), zoom 13.
The zoom buttons are restricted to 13–14 (half-level steps); one-finger drag
uses the same logical coordinates as the desktop camera. Pinch, data overlays,
performance benchmarking, and mobile-specific cache budgets are later steps.

Build/install first (the debug package ID is unchanged):

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

In another host terminal, from this directory, copy existing tiles only:

```sh
python3 tools/import_tiles.py
```

The helper defaults to `$XDG_CACHE_HOME/foxy` and `foxy-slint` (or `~/.cache/…`),
levels 13 and 14 around the test centre. `--cache` and `--extra` override paths.
It preserves the primary/supplemental layout and expiry records, copies no
expired supplemental tiles, requests nothing from the network and does not
modify host files. The archive is streamed via ADB `run-as` into the debug
app's private `files` directory. No root or shared-storage permission is needed.
Use only cached tiles you are permitted to transfer to your device. If a level
is unavailable, the helper reports it. Do not bulk-download tiles for this test.

Tap **Обновить** to retry previously missing tiles, or relaunch the APK. For
replacing already decoded images, relaunch. Check the centre, drag a short
way, tap +/−, reset, rotate, and background/resume. Empty regions indicate
absent or invalid local tiles; the screen reports loaded/missing/waiting.
Source tiles remain 256x256 and may look soft at high DPI: this is intentional
for comparison with the desktop math, not a final mobile map-quality choice.
Share one screenshot and the settled `[android-a2]` line, plus any crash log.

## A2.1: pinch zoom

The map wraps its existing drag area in Slint's built-in
`ScaleRotateGestureHandler`. Successive scale ratios and the moving centroid
are sent to the shared camera in logical viewport pixels. Rotation is ignored.
Pinch is limited to zoom 13–14; reversing at a limit responds immediately.
When a pinch starts, the ordinary drag is cancelled; if a finger remains down
at the end, lift it and start a fresh drag rather than jumping to its position.
No dependencies, Android permissions or tile import steps have changed.

Rebuild and run as above. With local coverage for both levels, test a slow
pinch around a recognizable off-centre landmark, two-finger translation,
repeated zoom in/out, one-finger drag before/after a pinch, and rotation of
the device. Verify that +/− and reset still work. Missing XYZ coverage can
still cause blank tiles at the level transition; this is not a pinch error.
A gesture end is logged as `[android-a2.1] pinch_end ...`. The common camera
math has a unit test for moving the zoom anchor (including at fixed zoom).


## A2.2: on-demand HTTPS for the current view

A2.2 adds INTERNET permission and reuses the existing desktop network worker
without changing the common cache or dependencies. The default is offline
viewing. Tap **Загрузить** (Fetch) to fill missing tiles of the currently
visible map at zoom 13–14, or **Стоп** to stop starting new requests. Changing
the camera or viewport cancels the request; an already started request can
finish. A fetch does not sweep other views or prefetch other zoom levels.
A request already explicitly started can finish while the app is backgrounded;
a foreground-only lifecycle policy is still a future improvement.

The existing worker uses the HOT endpoint operated by OpenStreetMap France,
an identifying User-Agent, HTTPS, one request in flight and at least 500 ms
between request starts. It keeps downloads in the private supplemental cache
with freshness metadata and stops HTTP after a failed request (including
429); relaunch to retry after resolving the cause. No production files or
previously imported tiles are removed. A second press on a fully cached view
should cause no additional HTTP requests. This is a limited interactive test,
not an offline region downloader or a production tile service. Use it only
within the provider's free/non-profit mobile use, attribution and moderate
traffic conditions: https://www.openstreetmap.fr/usage/ . Verify these terms
before distribution; use a different permitted provider or self-host for
other use cases. Disk pruning and conditional HTTP revalidation remain future
work. The displayed HTTP count is successful downloads / attempted requests
since launch, not the number of pending requests.

Rebuild/install with the usual `cargo apk2 run --target aarch64-linux-android
--lib` (on one line). Pan a short distance to a visible hole, tap Fetch and
keep the view still until the button resets. Check the map and the HTTP
counters. Return to this view without fetching or relaunch in airplane mode
to check reuse of still-fresh tiles. Imported tiles remain separate. Use
`adb logcat -d -s RustStdout RustStderr slint AndroidRuntime` for diagnostics;
share the `[android-a2.2] fetch_end ...` line and any `[slint-cache] HTTP stopped`
error. Do not clear application data or re-import tiles for this test.

## A3: shared mixed geometry

A3 directly includes the desktop `geometry.rs` and `geometry_tiles.rs` from
S3.20; the Android `overlay.rs` only adapts the results to UI image models.
The immutable fixture is exactly `Geometry::stress(initial, 10000)` (10 tracks,
12 polygons, 14 grid lines, 48 grid nodes and 200 waypoints across the whole
fixture). Only a portion fits on the phone at once. It is fixed geographically
at the initial centre; pan around it or tap Reset. These are synthetic data,
not imported tracks. Existing tile storage and network behaviour are unchanged.

The main mode uses LOD, compact 256px transparent geometry tiles, grid nodes
inside the tiles, separate cached waypoint sprites, and S3.19 multi-band
caching. S3.20 block culling and S3.15 basemap composition remain off. The
shared existing cache limit is 128 MiB worst-case tile pixels across all
bands (not a total RAM limit); mobile-specific budgets will be investigated
later. If the tile mode fails, draw the complete geometry in the desktop
full-raster fallback. The Geo button hides the geometry without moving the
camera; it retains the bounded cache. The status shows displayed tile and
waypoint-image counts and the geometry cache pixel memory. Basemap arrivals
alone do not rebuild geometry; unchanged views do no overlay work.

Build/install as before. No re-import of tiles, app-data reset or additional
Android permissions are needed. Check polygons, tracks, nodes and waypoints,
then toggle Geo off/on, pan, pinch both ways, rotate, and background/resume.
Check that Reset returns to the fixed fixture. The log emits `[android-a3]`
fixture and mode/band-change lines; share one screenshot, subjective
smoothness, and any raster fallback or crash. This is a correctness smoke
test, not yet A4's measured mobile benchmark. The existing debug APK may be
slower than an optimized build, especially while making a new zoom band.

## A3.1: real geodata from the desktop

Build the debuggable optimized test APK with the same signing key as A3:

```sh
env CARGO_APK_RELEASE_KEYSTORE="$HOME/.android/debug.keystore" CARGO_APK_RELEASE_KEYSTORE_PASSWORD=android cargo apk2 run --release --target aarch64-linux-android --lib
```

Stop logcat with Ctrl+C. From this directory use the same local `--data` and
`--grid` arguments as the desktop experiment, for example (replace the paths):

```sh
python3 tools/import_geodata.py --data /path/to/tracks --grid /path/to/grid.plt --grid /path/to/grid.wpt
```

Repeat `--data` and `--grid` for multiple inputs. `--data` accepts a file or
non-recursive directory, `--grid` an explicit file. The same formats and
importer as desktop are used (GPX, PLT, WPT, KML/KLM, FIT, TRK, MS). Explicit
grid files take priority over data duplicates. Original files are read-only.
The helper streams a bounded archive via ADB run-as (including Wi-Fi ADB),
stops the app and atomically selects the uploaded dataset. Relaunch the app
from its icon. The preceding imported dataset is removed from private storage
only after the new upload has been selected; map tiles are never touched.
The per-file limit is 256 MiB and the transfer limit is 512 MiB. An interrupted
upload can leave an unselected temporary generation, not a changed selection.

The title shows `Файлы` for imported data, `Тест` for the default synthetic
fixture, or `Ошибка импорта` for invalid data. On error the map stays available
without geometry. Import runs once at startup; large files can delay startup.
The centre and zoom range (13–14) remain unchanged, so choose the previous
S3 test data in this area. Check the `[android-a3.1] dataset=...` log line and
verify the geometry visually. To restore the synthetic fixture and remove the
previous selected imported dataset (only phone copies):

```sh
python3 tools/import_geodata.py --stress
```

Relaunch from the icon again. This is a development transfer helper, not a
production Android file picker. It requires the existing debuggable test APK;
there are no additional Android permissions or dependencies.

## A4: measured Android replays

Use the optimized, debug-signed APK as in A3.1. The two test buttons replay
240 camera updates on the fixed test centre at the current viewport/DPI.
**Тест** uses the desktop small pan/zoom path around zoom 13.25 (within XYZ 13)
with a fresh warmed geometry cache if Geo is on. **Зум-тест** runs a centered
13–14–13 excursion with a fresh cold geometry cache, including initial scene
construction. The mobile amplitude is intentionally smaller than desktop's
13–14.25. Existing interactive cache entries are discarded for a reproducible
geometry test, never files on disk. Keep the device in the same orientation
and foreground for all runs. The original camera is restored on completion.

The union of required basemap tiles is prepared locally before timing. If a
view has missing tiles, the test stops and navigates to a view with gaps; use
**Загрузить** explicitly, then retry. No automatic HTTP requests are made by
the replay. Rotate or press Cancel to abort. A detected rendering teardown or
long gap between timer callbacks also cancels a measured run.

Test with Geo off (standard), Geo on (standard), Geo on (wide). Share only
`[perf] android-summary` for each. Counts of geometry pixel bytes exclude
GPU textures, scene allocations and other process memory. `warm_ms` is
outside the measured interval; `total_*` times include overlay preparation,
map model updates and status properties, not GPU rendering. If supported,
Slint's rendering notifier counts completed rendering callbacks and intervals,
not actual display presentation. If unavailable, `rendered_fps=na`; camera
updates/s are not a substitute. The last update may still be awaiting redraw
when measurement finishes, as on desktop. No redraw is forced for the probe.


## A4.1: mobile geometry cache target

The new **Кеш 128 / Кеш 64** button on the existing test row selects the
original A4 policy (default) or an additional 64 MiB soft target on actual
cached, compact RGBA image bytes. Switching resets the in-memory geometry
cache only. Both replay modes use the selected policy and start with fresh
geometry cache state as in A4. Compare the two **Зум-тест** runs with Geo on,
identical orientation and map viewport, preferably repeated if results vary.
No APK data deletion or file import is required.

The shared entry cap, LOD, tile size, resolution and band tolerance remain
unchanged. In 64 mode, after tile construction, oldest inactive bands are
removed until the sum of active and retained pixel bytes is within target,
or there are no inactive bands left. The active band is protected in full,
including offscreen tiles and warm replay coverage. Thus the 64 MiB target
is soft, may be exceeded by the active band, and does not limit transient
allocations, GPU textures, scene memory or total process RAM. The desktop
uses the original policy unless explicitly configured otherwise.

The compact summary adds `line_cache_target_mib`, `line_budget_evictions`
(additional whole-band evictions caused by the soft target, not the original
entry/scene limits), and `line_over_target_updates` (post-trim measured tile
frames exceeding the selected target). Compare peak_line_cache_mib,
band_reuses, line_builds, cpu_over_16ms, and frame_interval_max_ms. This
experiment deliberately does not move rasterization to another thread.


## A4.2: optional reduced static geometry sampling density

The new **HD / 2.5×** button on the existing test row toggles the static
geometry tile sampling density. HD (default) is exactly the A4.1 density.
2.5× caps the reference input DPI at 2.5 before the unchanged zoom-band
oversampling factor of 2^0.25. For a display DPI of 3.5 this changes the
reference raster DPI from about 4.162 to 2.973; for display DPI <= 2.5 it
has no effect. It does not change the actual display DPI, map scale,
logical line/symbol sizes at the reference zoom, map tile images, native
waypoint images, or the track LOD scale (which still uses full density).
The 256-pixel geometry tile grid is coarser in world space; the GPU scales
these images to the original viewport. Some loss of edge detail or changes
in filtering at tile seams are possible. Full raster fallback is unchanged.

Changing either cache policy resets the RAM geometry cache only. Keep the
budget on 128 for this comparison. With Geo on and the same orientation,
run **Зум-тест** once in HD and once in 2.5×. Compare the summary, including
`line_dpi_cap` (off or 2.50), `line_peak_raster_dpi` (actual maximum among
measured tile updates, zero if none), peak_line_cache_mib, line_builds,
CPU and frame interval peaks. Also compare fine track outlines and grid
nodes visually, at both ends of the zoom range. No disk files or map cache
are changed. This experiment reduces work but still builds synchronously;
it does not guarantee a maximum UI latency. Desktop defaults are unchanged.

## A4.3: experimental background geometry cache

2.5x is now the initial geometry density; HD remains selectable. The new
**Синхр / Фон** button toggles synchronous (initial) and background geometry.
With Geo on, cache 128 and density 2.5x, compare **Зум-тест** in both modes
in the same orientation. The ordinary **Тест** deliberately continues to
use synchronous prewarming and rendering in either mode, so the existing
warm-cache baseline is preserved. Interactive navigation uses the selected
mode. Switching policy resets only RAM geometry caches, not map files.

A single worker owns a cache of shared premultiplied pixel buffers, using
exactly the same scene preparation, LOD, tile placement, cropping and cache
policy as the synchronous cache. It never creates Slint Images. The UI
thread converts shared buffers to Images and reuses them by identity. No
more than one raster job is submitted at a time; when it completes the
next request uses the latest camera, not a backlog of intermediate views.
A policy reset invalidates the old generation; the running job is allowed
to finish but its result cannot enter the new generation.

During a miss the previous completed band is reprojected to the actual
camera using its own world lattice. Some tiles may be absent on a newly
visited area, and a previous band may temporarily be blurred or have a
slightly different stroke width. No old screen coordinates are reused.
The cold replay starts without a displayed snapshot. A failed worker job
is reported and uses the existing full-raster fallback. The last displayed
snapshot and one completed-but-not-yet-consumed result can retain pixel
buffers beyond the worker cache's reported budget. GPU resources, scratch
allocations, original geodata and snapshots are not process RAM accounting.

Summary: `line_background`, `line_waiting_updates` (no complete accepting
band), `line_preview_updates` (old reference band), `line_incomplete_updates`
(some requested tile IDs not known, including empty-start cases),
`line_no_snapshot_updates` (no usable snapshot), `line_jobs_done`,
`line_worker_ms` (sum of completed job durations), `line_waiting_final`,
`line_job_pending_final`, `line_max_wait_streak`. The build/eviction counts
and peak cache bytes in async mode describe completed jobs received during
the measured interval, not work still in flight. `incomplete_updates`
continues to mean missing map tiles. Compare the FPS and CPU/interval peaks
alongside coverage metrics, not FPS alone. Check that the geometry settles
and aligns with the map after each gesture. If the experiment misbehaves,
switch to Синхр; there is no need to uninstall or reimport data.


## A4.4: accepted Android defaults and idle overlay

The initial Android settings are now **Фон**, **2.5x**, **Кеш 128**.
The synchronous mode, HD density and 64 MiB soft target remain selectable.
The ordinary warm **Тест** still uses synchronous preparation/rendering as
an experimental baseline, and **Зум-тест** uses the selected mode.

When interactive navigation stops and the background facade has no
outstanding job or unconsumed result, the unchanged overlay skips per-tick
row preparation. The 16 ms UI timer and map cache polling are unchanged;
while a geometry job is outstanding, its result is still polled even if
the camera stops. Viewport, camera, visibility and policy changes still
trigger updates. This is not a measured battery-life improvement.

After a fresh launch check the default labels, pan/zoom and let the view
settle; the pending ellipsis should disappear. Switch Geo off/on, rotate,
and toggle Synch/Background to verify that results are still delivered.
Repeat the background zoom replay once; compare with A4.3. No new fields,
assets, dependencies or file migrations are needed. Desktop rendering and
cache defaults are unchanged.

## D2.3b: shared XYZ camera

Android now uses the same `foxy-core::map::xyz` camera as the desktop
prototype via the existing map facade. Gesture handling, zoom limits,
background geometry, caches, data paths and application ID are unchanged.
The new local Cargo dependency is Android-only. Rebuild with the existing
release signing command; no data import or cache migration is required.


## FoxyDrop (A5.12)

Откройте комплект, нажмите FoxyDrop на верхней панели, выберите IPv4-адрес
локальной сети и запустите приём. Откройте показанный HTTP-адрес или QR-код
на другом устройстве и отправьте файлы через прежнюю страницу FoxyDrop.
Используйте доверенную сеть: авторизации нет, как и в настольной версии.
Поддерживаются GPX, MS, PLT, KML, WPT, FIT и TRK, до 100 МиБ на файл.

Принимаются файлы в исходную общую папку `<комплект>/10-Tracks`, а не во
внутреннюю копию комплекта. При необходимости создаётся 10-Tracks; при
совпадении имён подбирается новое имя без перезаписи. Подтверждение в
браузере выдаётся после успешной записи через Android SAF. Для отображения
на карте загрузите полученные файлы обычной кнопкой «Геоданные».

Закрытие экрана FoxyDrop оставляет приём включённым (кнопка подсвечена).
Чтобы остановить его, откройте экран и нажмите «Остановить». Перед выбором
другого комплекта, восстановлением/очисткой сессии или сменой рабочей
папки сервер останавливается и завершает начатые операции записи.
Автоматического запуска при восстановлении сессии нет. Постоянная работа
в фоне Android не предусмотрена. Выдача файлов на другие устройства
оставлена для следующего этапа.


## FoxySync (A5.13)

Оба устройства должны иметь открытый комплект и находиться в одной локальной
сети. Откройте FoxySync (folder-sync) и выберите роль «Координатор поиска»
либо «Оперативный картограф». У ОК пустое поле IP означает автообнаружение;
если оно не работает, укажите Wi-Fi IPv4-адрес Координатора вручную.
При первом соединении сравните код на обоих устройствах и подтвердите
его на каждом. Сопряжение сохраняется отдельно от сессий; сброс доступен
только при выключенном FoxySync. Сетевой протокол тот же, что на десктопе
(TCP 40721, UDP 40722); VPN и изоляция клиентов Wi-Fi могут мешать соединению.

- ОК → Координатор: обычные геофайлы непосредственно в 10-Tracks.
- В обе стороны: файлы в 10-Tracks/2OK, включая вложенные каталоги.
- Android сохраняет принятые файлы в исходное SAF-дерево; внутренний
  устойчивый кэш нужен общему транспортному сервису и журналам приёма.
  Перед подтверждением записи проверяется и публикуется полный файл.
- Изменения принятых файлов обновляют соответствующие объекты карты
  Координатора, сохраняя видимость и идентификаторы существующих элементов
  приёмного слота. Ручные копии из того же пути не затрагиваются.
  Новые файлы из 2OK автоматически на карту не импортируются.
  Мобильный лимит автоматического разбора — 64 МиБ на геофайл; более
  крупный принятый файл остаётся на диске.
- Конфликты имён, ограничения 2OK и защита от обратной отправки используют
  существующие общие правила FoxySync. Удаления исходных файлов не
  передаются партнёру.
- Переключение комплекта/сессии или рабочей папки останавливает сетевые
  службы до смены исходного дерева. Закрытие только экрана FoxySync
  не останавливает обмен. При повторном запуске приложения сервис выключен.
- После успешного запуска Координатора FoxyDrop отключён до выхода из
  приложения, как на десктопе. Мобильного FoxyUpload пока нет.

Папка 2OK должна называться именно 2OK. Для первого запуска на большом
комплекте необходимы свободное место во внутреннем хранилище и время на
подготовку копии перед подключением. Пока FoxySync включён, Android запускает
foreground service типа connectedDevice: можно свернуть приложение, открыть
файловый менеджер и положить файлы в 2OK текущего комплекта. Обмен не зависит
от отрисовки карты. Постоянное системное уведомление FoxySync позволяет
вернуться в приложение или остановить обмен. Основное окно имеет режим
singleTask: и уведомление, и значок приложения открывают уже существующий
экземпляр вместо создания второго контроллера FoxySync. На Android 13+ разрешение
на уведомления запрашивается однократно; отказ не запрещает запуск службы.
Служба не перезапускается автоматически после завершения приложения.
Работа при выключенном экране или после принудительного завершения
приложения не гарантируется. Если фоновые
системные ограничения не позволяют автоматическое обнаружение, используйте
ручной IP. Кэш не заменяет общую папку; не удаляйте его вручную во время
FoxySync (он хранит также журналы приёма).

Для cargo-apk2 используется явный AndroidManifest.xml (manifest_override
в Cargo.toml), где объявлены служба и необходимые разрешения. При следующем
изменении версии Android-пакета обновляйте versionName и versionCode в XML.
Текущий versionCode (16777517) выше значения ранее автоматически
сгенерированного APK (16777472); удалять приложение для обновления не нужно.


## Выделение и экспорт (A5.14)

Долгое касание строки (500 мс) меняет её выделение. Треки и точки можно
выбирать одновременно, в разных папках, даже если объект скрыт или не
попадает в текущий фильтр. Движение пальца отменяет распознавание тапа;
кнопки видимости и заголовки папок сохраняют прежнее поведение.
Короткое касание выделенной строки открывает действия для всей группы,
а невыделенной при наличии выделения — только снимает общее выделение.
Следующее короткое касание открывает действия одного объекта.

Панель под местом касания (над ним, если снизу недостаточно места) содержит
иконку Export. Выберите способ («Поделиться» либо «Сохранить»), затем
доступный формат. GPX/MS/KML поддерживают смешанные группы, PLT — один
трек без точек, WPT — точки без треков, FIT — не более одного трека.
Используются те же экспортёры и имена файлов, что в десктопном приложении.

При сохранении открывается системный Files, стартовая папка — 10-Tracks
текущего комплекта при наличии разрешения. Можно выбрать 2OK или другую
папку. При отправке стандартный Android Sharesheet выдаёт выбранному
приложению временный доступ только на чтение к готовому файлу.
Исходные объекты не изменяются. Временные копии для Share сохраняются
до 7 дней (очистка при следующем экспорте), чтобы получатель мог прочитать
их и после закрытия FoxyXplorer. Выделение не сохраняется в сессии.


## Свойства треков и точек (A5.15)

Одиночное контекстное меню содержит «Свойства» (шестерёнка) перед Export.
Для группы из нескольких объектов команда отключена. Первое короткое
касание невыделенной строки снимает выделение сразу во всех списках,
не открывая контекстное меню; повторное касание открывает меню строки.

Окна свойств используют общие правила foxy-core: шаблон имён треков,
позывные, стили линий и заполнения, категории точек из CSV, палитры.
Координаты принимаются в десятичном формате, градусах и минутах/секундах
или относительно узла сетки (магнитное склонение WMM2025 — как на десктопе).
Поля прокручиваются, кнопки действий остаются внизу.
«Применить» атомарно обновляет снимок геоданных текущего комплекта,
после чего обновляются слой карты и списки; исходные геофайлы остаются
неизменными. «Отмена» отбрасывает черновик. До применения карта не
перерисовывается по каждому изменению. Для трека «Сохранить» открывает
выбор формата и системный диалог Files; свойства применяются только после
успешной записи файла. Для точек сохранение в файл остаётся доступным
через Export. Объекты, полученные FoxySync, доступны только для просмотра
свойств. Сам обмен не останавливается; автоматический импорт на карту
отложен до закрытия окна свойств.

### A5.15-fix1

«Исходник» теперь отображается статическим текстом с переносом длинного
пути, без фокуса, выделения и вставки через Android IME. Повторный ручной
импорт PLT, WPT и других форматов создаёт независимые копии с новыми ID,
не меняя загрузки, уже сохранённые в сессии. Снимки предыдущих версий
читаются без миграции; в новых снимках допустимы одинаковые пути ручных
импортов, но приёмные слоты FoxySync по-прежнему уникальны по пути.


### A5.15-fix2

Окна свойств компактнее: связанные поля размещены в одной строке,
на узком экране часть полей переносится; дополнительные цвета
раскрываются ниже основной палитры. «Исходник» — выделяемый текст
Slint (StyledText), без редактирования и вставки. «Копировать»
копирует выделенный фрагмент или весь исходник, если выделения нет.
Чёрный удалён из основной палитры фона точек; существующие цвета
не меняются, произвольный цвет остаётся доступен по HEX.
Системный диалог сохранения файлов не изменён.


### A5.15-fix3

Уточнены пропорции полей по макетам и выравнивание кнопок действий.
Дополнительная палитра использует исходные 60 цветов в 15 столбцах
(10 на узком экране), по умолчанию свёрнута. Если в «Исходнике» нет
выделения Slint, «Копировать» открывает нередактируемый Android TextView:
долгое касание и системные ползунки позволяют выделить часть пути,
«Копировать всё» копирует весь путь. Исходный объект не редактируется.


## Контекстные панели: центр и удаление (A5.16)

«В центр» вписывает трек или группу треков/точек в карту; для одной
точки сохраняет масштаб. Плавающий список сворачивается, выделение
сохраняется. «Удалить» запрашивает подтверждение и удаляет выбранные
объекты только из текущей сессии. Исходные файлы не меняются.
Управляемые объекты FoxySync запоминаются по исходным позициям в файле
и не возвращаются при очередном обновлении этого файла. Снимки
предыдущих версий читаются с пустым набором удалений.
Комплект без карт и сетки с папкой 10-Tracks открывается как рабочий
комплект на IMG или Esri. Сообщения FTP используют русские формулировки,
отказ авторизации 530 сообщает о проблеме логина/пароля.

## Контекстные панели: копирование, проекция, измерение (A5.17)

- Копирование одного трека с уникальным именем и независимым ID; исходный файл не изменяется.
- Три формата координат WPT из общего ядра в системный буфер обмена.
- Проекция одной точки по магнитному азимуту и расстоянию; измерение между двумя точками в порядке их выделения.
- Созданные объекты сохраняются в снимке сессии, в том числе при перезапуске.
- Свёрнутые заголовки резервируют место для трёхзначного количества и увеличиваются для больших сессий.

## Упрощение и очистка треков (A5.18)

- В настройках допуск упрощения: 0.1–10.0 м, шаг 0.1 м, по умолчанию 2.2 м. Значение хранится в mobile-settings.json в десятых долях метра.
- В контекстной панели выделенного трека/группы треков кнопка funnel упрощает геометрию общим алгоритмом. Кнопка broom-sparkles запускает обычную очистку одного трека (без экспертного режима).
- Полигоны и полученные по FoxySync управляемые треки защищены от обработки; можно работать с независимой копией трека.
- Консервативные автоматические исправления сохраняются в снимке сессии. При наличии кандидатов для проверки открывается виртуализированный список исходных точек уже исправленной геометрии, с предвыделенными кандидатами. Тап меняет выделение, В центр показывает конкретную точку на карте; Найденные/Все точки меняет представление, скрытое выделение учитывается отдельно.
- Разорвать/Соединить/Удалить/Удалить с разрывом применяют общий редактор TrackList только к явно выделенным точкам. Повторить очистку запускает очередной этап. Исходные файлы не изменяются.

## Верстка FoxyDrop и исходника (A5.18a)

- FoxyDrop — компактное прокручиваемое модальное окно: выбор IP и обновление до запуска, URL и QR после запуска, статус и счётчик ниже, кнопка запуска/остановки в центре нижней строки.
- Исходник в свойствах трека и точки ограничен одной строкой. Полное исходное значение доступно через «Копировать»; выбор и копирование фрагмента выполняются в нативном диалоге, а в поле отображается однострочный текст с многоточием (A5.18b).

## Тема мобильного интерфейса (A5.19)

- Настройки → Тема: Тёмная (по умолчанию), Светлая, Системная. Выбор сохраняется в mobile-settings.json и применяется без пересоздания Activity, очистки сессии или перезапуска сетевых служб.
- Общая палитра Slint для панелей, списков, форм и стандартных виджетов. В режиме «Системная» учитывается ночной режим Android. Нативные диалоги приложения получают соответствующий Material-контекст при открытии; внешние системные окна выбора файлов и Share управляются Android.
- Цвета геоданных, сетки, тайлов, значков и надписей объектов на карте остаются независимыми от темы интерфейса.

## Список точек и структура треков (A5.20)

- Контекстная панель: список исходных точек, объединение выбранных треков в порядке исходного списка, разделение на треки по сегментам, преобразование области в обычный трек (стиль полигона сохраняется).
- Обычный список использует виртуальную таблицу очистки: выбор исходных точек, центрирование, разделение/сшивание сегментов, разрыв/соединение, удаление, выбор вне сетки (общий порог >500 м до ближайшего опорного узла). Защищённые треки FoxySync доступны для просмотра, но не редактирования. Изменения сохраняются в снимке сессии, исходные файлы не изменяются.

## Однострочная контекстная панель (A5.20a)

- Все команды треков и точек располагаются в одном ряду; на узком экране ширина кнопок адаптируется. Крестик основной панели убран: касание карты закрывает её, как и прежде.

- A5.20b: крестик в подменю экспорта также убран; касание карты закрывает подменю.

## FoxyUpload и выборочная загрузка FTP (A5.21)

- Кнопка cloud-upload в контекстных панелях треков и точек открывает подготовку FTP. Поддержано смешанное выделение: по одному PLT на трек, один WPT на все точки (имя WPT можно менять). Папка сервера по умолчанию совпадает с именем комплекта.
- Используются профиль FTP из Android Keystore, общие экспортёры и FTP-клиент, а также оригинальная GPX-сетка привязки из комплекта, если она есть. Существующая сетка GPX на сервере не заменяется. При активном FoxySync выгрузка недоступна.
- Сначала создаются локальные файлы в 10-Tracks через SAF (при совпадении имён — с суффиксом), затем отдельное подтверждение отправки неизменяемых копий с исходными запланированными именами. FTP не шифруется; одноимённые удалённые PLT/WPT могут быть заменены. Отмена и повтор оставшихся файлов не запускают экспорт заново. WPT+ добавлен в A6.1 (см. ниже).
- При загрузке с FTP диалог показывает количество отсутствующих PLT/WPT по именам (без учёта регистра) непосредственно в 10-Tracks. Можно скачать только отсутствующие или все файлы. Содержимое одноимённых файлов не сравнивается. Общий манифест и сетка привязки перепроверяются по-прежнему; уже появившиеся локальные файлы в режиме «только отсутствующие» пропускаются при сохранении.

- A5.21a: поправлена ширина прокручиваемого текста FoxyUpload, добавлены боковые отступы; горизонтальное смещение отключено.


## Плавающие меню и уведомления (A5.22)

- Карта занимает всю доступную область Android с учётом системных отступов. Кнопка меню слева сверху раскрывает горизонтальную прокручиваемую полосу прежних команд; повторное касание кнопки или появление системного сообщения закрывает её (A5.22a). Выбор команды сам по себе меню не закрывает; при открытии диалога меню временно скрывается.
- Добавлены переключатели сетки привязки, её подписей и локальных точек Wiki. Они работают независимо от геоданных; доступность определяется содержимым комплекта. Пока это переключатели представления текущего запуска, не параметры сохранённой сессии.
- Ниже кнопки меню — отдельная вертикальная панель инструментов. Выбор режима не закрывает панель.
- Системные сообщения над картой занимают одну строку справа от меню и исчезают через 3 секунды после окончания операции; касание открывает полный текст. Во время длительной операции сообщение не исчезает и сохраняется доступная кнопка отмены. Ошибки основных операций показываются отдельно до закрытия, специализированные диалоги FTP, Drop, Sync и редакторов сохраняются.
- Работающие FoxySync и FoxyDrop отображаются круглыми зелёными индикаторами над нижней картографической атрибуцией. Касание открывает то же окно, что и команда в меню. Индикация привязана к существующим состояниям сервисов, их жизненный цикл не изменён.


## Рисование треков и областей (A5.23)

- В панели «Инструменты» доступны pen-tool (трек по точкам), pentagon (многоугольник) и radius (окружность); они используют общие доменные конструкторы и SVG-превью из foxy-core/foxy-render, как десктоп.
- Инструменты доступны с открытым комплектом, в том числе пустым (только 10-Tracks). Короткое касание карты добавляет вершину. Перетаскивание одним пальцем и щипок меняют вид карты, не добавляя вершин. Для окружности первое касание задаёт центр, второе — географический радиус, следующие касания изменяют радиус. Радиус ограничен так же, как на десктопе (1 м — 5000 км).
- Под инструментами появляются undo (последняя вершина; у окружности сначала радиус, затем центр), галочка (завершить) и крестик (отбросить черновик и вернуться к панорамированию). Галочка активна при двух точках трека, трёх различных вершинах многоугольника или заданном радиусе окружности. Панорамирование можно выбрать отдельно для паузы и затем вернуться к тому же черновику.
- Черновики показывают измерения длины и магнитного азимута, а для областей — также площади/радиуса по общим алгоритмам. Черновики не входят в автосохранение или именованные сессии. Нельзя заменить комплект/сессию, пока не завершён или не отменён черновик. Смена на другой инструмент рисования также требует завершения или отмены.
- Завершённый объект появляется в списке треков, сохраняется в приватном снимке сессии, получает FileSource::New и обычные свойства/экспорт. В 10-Tracks автоматически не создаётся файл; это отдельная операция сохранения или экспорта. При ошибке записи черновик остаётся доступен для повторной попытки.


## Редактирование геометрии (A5.24)

- Откройте контекстную панель одного трека или области в списке и нажмите spline-pointer («Редактировать геометрию»). Отдельного инструмента выбора объектов на карте нет. FoxySync-защищённые объекты недоступны для редактирования: сначала нужна копия.
- Треки: перетащите исходную вершину; касание ребра вставляет новую точку, которую можно сразу переместить. Новая точка не получает искусственных GPS-метаданных. Выбранная вершина выделяется синим, trash удаляет её с сохранением границ других сегментов.
- Многоугольники: перемещение вершины или центра (оранжевый квадрат), касание ребра для вставки, удаление выбранной вершины. Для окружностей — перенос центра и изменение радиуса перетаскиванием контура. Используются исходные индексы и общие hit-test/геометрические операции десктопа.
- Карта панорамируется при перетаскивании пустого места, щипок отменяет незавершённое перетаскивание и масштабирует карту. Ладонь временно приостанавливает редактирование; spline-pointer возобновляет. Undo отменяет последовательные законченные правки (ограниченная история до 16 операций, до 32 МиБ, минимум один шаг), галочка сохраняет всё, крестик отбрасывает всё.
- Исходный объект не меняется до успешного сохранения приватного снимка. ID, свойства, источник и остальные данные сохраняются; неизменённые исходные вершины не пересоздаются. Скрытый исходный объект показывается в предпросмотре и становится видимым после успешного изменения. Автоимпорт FoxySync откладывается до выхода из редактора, сеть продолжает работать. Остальные операции с геоданными блокируются до выхода из редактора. Исходные файлы 10-Tracks не перезаписываются.


## A5.24a: арбитраж тапа и щипка

- Тап рисования и отпускание маркера редактирования подтверждаются через короткое окно 180 мс. Если за это время распознан щипок, неподтверждённые операции удаляются, временное перемещение/вставка вершины отменяется. После окончания щипка короткое защитное окно продлевается при остаточных событиях указателя; они не должны создавать точки или менять радиус.
- Координаты обычных тапов фиксируются при отпускании; несколько быстрых тапов сохраняют порядок. Команды завершения и Undo обрабатываются после предшествующих допустимых тапов. Изменение камеры/размера окна отменяет неподтверждённое перетаскивание маркера.
- Проверка на устройстве: щипок с разным порядком отпускания пальцев, медленный щипок, повторные щипки, переход от перетаскивания вершины к щипку, быстрые одиночные тапы и рисование окружности. Контакты в защитном окне могут быть проигнорированы; после щипка поднимите оба пальца и начните новое касание.


## A5.24b

- Иконка редактора геометрии в контекстной панели и панели инструментов заменена на `spline-pointer` (локальная копия Lucide v1.8.0, ISC; уведомление в SVG). Иконка открытия панели инструментов не меняется.
- Убраны избыточные ограничения min-width/min-height у двух ScrollView с явными размерами, вызвавшие предупреждения Slint.


## A5.25: создание точек

- В панели инструментов кнопка circle-plus («Создать путевую точку»), как на десктопе. Требуется открытый комплект (включая пустой). Выберите инструмент и коснитесь карты: откроется «Новая точка» с именем, точными координатами, общими цветами и категориями. На карте показывается отдельный черновой маркер; исходник для новой точки не показывается.
- «Создать» добавляет точку с FileSource::New в приватный снимок сессии тем же способом, что и применение свойств. Список и карта обновляются после успешной записи. «Отмена» и крестик отбрасывают черновик без расходования ID, не создавая файл. При ошибке сохраняется открытый редактор. Для записи WPT/FTP используйте существующий экспорт/отправку.
- Инструмент остаётся выбранным после создания или отмены, можно быстро поставить следующую точку. Панорамирование и щипок используют общий арбитраж жестов A5.24a, не создавая точек; выбрать инструмент нельзя во время незавершённого рисования или редактирования геометрии. Кнопки отмены/завершения рисования не нужны в режиме создания точек.
- При групповом выделении «Свойства» не показываются; ширина контекстной панели учитывает это.


## A5.26: онлайн-подложки

- В разделе «Карты» после IMG и карт комплекта четыре сетевых источника в общем порядке десктопа: Openstreetmap (HOT), OpenTopoMap.cz, Sentinel-2 cloudless, ESRI World Imagery. Названия, URL, атрибуция, кеши, диапазоны нативного зума, ограничения запросов и обработка ошибок берутся из текущих десктопных модулей; сетевой код не дублируется.
- При увеличении за предел нативного зума используется последний разрешённый уровень (например, Sentinel-2 — z14, OpenTopoMap — z18); камера и векторные слои не сбрасываются. Скачивается только видимая область, сначала её центр. При смене источника отменяются задания старой подложки и очищаются её экранные тайлы, дисковый кеш сохраняется. Пауза провайдера OTM и недоступные тайлы отображаются на карте.
- Подложка сохраняется в автосессии и именованной сессии, в том числе без комплекта. Старое значение `"Xyz"` по-прежнему означает Esri. При первом запуске, новом комплекте и очистке сессии действуют прежние правила выбора IMG/первой карты/Esri.
- Проверить на устройстве: все четыре источника на одном участке, быстрые переключения и переключения на IMG/OZF2, корректность надписи авторства, зум выше предела Sentinel-2, перезапуск с каждым источником, открытие старой/новой именованной сессии, восстановление после потери сети. Copernicus DEM — отдельный следующий этап.


## A5.27: Copernicus DEM

- Кнопка mountain в главном меню переключает независимую полупрозрачную тепловую карту над любой подложкой, под геоданными и сеткой. Используются общие загрузчик, планировщик, TIFF-декодер, адаптивная палитра и отрисовка десктопа. Кеш находится в закрытом каталоге приложения files/foxy/dem/glo30; сначала проверяется кеш, сетевые запросы начинаются после остановки карты. При изменении камеры изображение и шкала старого кадра скрываются.
- Горизонтальная шкала внизу карты (от меньшей высоты слева к большей справа), над атрибуцией источников. Значки сетевых сервисов располагаются над шкалой; плавающие списки учитывают её высоту. Состояние/ошибки DEM не используют всплывающие сообщения приложения.
- При запуске DEM отключён; сохранение состояния видимости предусмотрено этапом A5.33.
- Проверить на устройстве: включение на IMG, OZF2 и онлайн-картах; смена масштаба/панорамирование, совпадение карты и шкалы; быстрое включение/выключение; повторный просмотр из кеша без сети; сетевые ошибки; портрет/альбом, длинная атрибуция, активные сервисы и плавающие списки.

## A5.28: плашки объектов-областей

- Для видимых сохранённых окружностей и многоугольников отображаются плашки: имя, радиус/периметр, площадь. Положение, единицы, точность и оформление те же, что на десктопе; переиспользуются вычисления foxy-render::areas и общий компонент area-info.slint.
- Плашка показывается, когда центр области находится на экране. Географические измерения кешируются до изменения набора объектов/видимости; движение камеры только перепроецирует координаты. Плашки не изменяют геометрию, не перехватывают жесты карты и не требуют комплекта либо конкретной подложки.
- Кнопка ruler («Плашки областей») в главном меню переключает только сохранённые плашки, по умолчанию они включены. Измерения инструментов создания и редактирования остаются видимыми; при редактировании исходная плашка убирается до завершения/отмены.
- Проверить: окружность/полигон после создания, изменение имени и геометрии, удаление, глаз объекта/группы, переключатель на неподвижной карте и во время рисования, панорамирование/масштабирование, смена подложки, загрузка/очистка сессии. Сохранение самого переключателя — A5.33.

## A5.29: режимы раскраски треков

- Кнопка palette в главном меню переключает режимы «По свойствам» → «Радуга» → «По датам» → «По свойствам». Активные дополнительные режимы подсвечиваются и обозначены подписью под иконкой; меню не закрывается при обычном переключении.
- На карте и в списке треков используется одна таблица переопределений цветов из десктопного foxy-services::track_display. В радуге участвуют только обычные треки; БПЛА/Борт, задачи, Veter и объекты-области сохраняют цвета. По датам одинаковые даты имеют одинаковый цвет от синего к красному; учитывается дата имени/времени по общим правилам, задачи, области и треки без даты не перекрашиваются. В обоих режимах учитываются скрытые треки.
- Переопределения существуют только в визуальном слое. Свойства, экспорт, сессия, видимость и группировка не меняются. Импорт или изменение объектов пересчитывает цвета в текущем режиме с прежним seed радуги; новая сессия/новый комплект и очистка возвращают раскраску по свойствам. При повторном входе в радугу выбирается новый seed, как на десктопе.
- Проверить: все три режима, совместимость с каждым режимом группировки и поиском, глаза объектов/папок, редактирование, экспорт и добавление треков, открытие/очистка сессии, быстрое переключение при отрисовке большого списка. Состояние режима пока не сохраняется.

## A5.30: панели, выделение и Undo/Redo

- Четыре кнопки слева сверху вниз: Главное меню, Видимость (eye-dashed), Редактирование (square-dashed), Инструменты. Первые три открывают короткие горизонтальные ряды без скролла; одновременно открыт только один из них. Инструменты остаются независимыми, кнопки черновика и правки геометрии находятся во втором вертикальном столбце. На узких экранах горизонтальные кнопки сжимаются; короткую вертикальную панель при необходимости можно прокрутить.
- Главное меню: HTTPS, комплект, геоданные, зазор, открыть/сохранить/очистить сессию, FoxySync, FoxyDrop, настройки. Видимость: сетка, подписи, точки Wiki, плашки, DEM, палитра, зарезервированные кнопки Wikimapia/поиска. Edit: Undo, Redo, выделить всё, снять выделение, удалить.
- «Выделить всё» использует общий выбор видимых объектов десктопа (треки, области, точки независимо от фильтра/папок). Массовое удаление использует существующее подтверждение и удаляет только записи сессии, не исходные файлы. Групповое выделение и контекстные действия остаются прежними.
- История локальных успешных транзакций (импорт, создание, свойства, копирование/обработка, удаление, геометрия, список точек) использует снимки мобильного Dataset с общими буферами SharedSegments. До 50 шагов и до 128 МиБ дополнительной памяти; самые старые шаги вытесняются при достижении лимита. Не сохраняется после перезапуска, смены комплекта/сессии или очистки. У Undo/Redo отдельные кнопки от отката незавершённых черновиков.
- Как на десктопе, текущие слоты FoxySync и их dismissals не откатываются: удалённые управляемые объекты не возвращаются, более новые полученные файлы остаются. Перед удалением таких объектов есть предупреждение. При восстановлении сохраняются монотонный ID-allocator, текущая раскраска и видимость сохранившихся объектов; сначала worker проверяет/атомарно сохраняет новый снимок, только затем меняется история.
- Проверить: расположение всех четырёх панелей в портретной/альбомной ориентации, системные сообщения и списки, смешанное выделение/фильтр/глаза, подтверждение и отмена удаления, Undo/Redo нескольких разных операций и сброс Redo при новом редактировании, FoxySync между шагами, очистка и переключение сессии.

## A5.31: сетка UTM

- В панели «Видимость» после подписей сетки привязки — независимая кнопка UTM (grid-2x2). Панель по-прежнему без горизонтальной прокрутки, кнопки адаптируются к ширине экрана.
- Обе Slint-версии используют общий векторный адаптер поверх `foxy_core::map::utm::build_overlay`. Шаг, зоны, границы зон, подписи, предупреждения при недостаточном масштабе и вне покрытия совпадают с десктопными; координаты в логических пикселях. На мобильном подписи у левого края смещены от основных четырёх кнопок.
- UTM работает с IMG, OZF2 и всеми онлайн-подложками, в том числе без комплекта. Автоматический цвет по правилам десктопа: белый на спутниковой подложке, красный на топографической. Сетка не зависит от сетки привязки, её подписей или DEM. По умолчанию выключена; запоминание переключателей — A5.33.
- Пересчёт выполняется только при изменении видимости, камеры или viewport; цвет обновляется отдельно, без пересчёта геометрии.
- Проверить на устройстве: включение/выключение без комплекта; масштабирование, панорамирование, поворот экрана; границу зон и смену зоны, автоматический шаг и подписи; IMG, спутник, топографическую подложку, DEM и сетку привязки одновременно.

## A5.32: слой Wikimapia

- Кнопка map-pinned в панели «Видимость» управляет независимым онлайн-слоем Wikimapia; по умолчанию выключен. Комплект не требуется. Запоминание видимости — A5.33.
- Общий Slint-адаптер desktop_wikimapia использует прежний scheduler foxy-services, геометрию, кэш, HTTPS, задержку запросов, лимиты API, обработку ошибок и сведения об объектах. На спутниковой подложке контуры золотистые, на остальных — красные, под геометрией пользователя.
- В настройках «Личный ключ Wikimapia…» открывает парольное поле Android и позволяет сохранить, заменить или удалить ключ. Используется отдельный AES-GCM ключ Android Keystore; прежний FTP-профиль сохраняет свой ключ, слот и формат. Личный API-ключ не записывается в сессии, рабочую папку или логи; общий встроенный ключ для Android не используется. При включении слоя передаются границы видимой области серверу Wikimapia.
- Статус API и обязательная атрибуция CC BY-SA 3.0 отображаются внизу карты. Короткий тач внутри контура в Pan/Zoom открывает компактную карточку с описанием, адресом, категориями и кнопкой перехода на сайт. Используется общий hit-test; короткий тач по пустому месту закрывает карточку. Щипок, панорамирование и инструменты рисования/редактирования не открывают карточку.
- Проверить: ввод, замена и удаление ключа; перезапуск, сохранность FTP-профиля; включение без комплекта, недостаточный масштаб, неверный ключ и отсутствие сети; кэш, смена подложки, DEM и UTM одновременно, поворот экрана, короткое касание/щипок/панорамирование, сведения и переход на сайт. На десктопе проверить прежний ключ, контекстное меню, наведение и открытие сведений.

## A5.33: состояние отображения

- В приватный autosave и именованную сессию добавлены признаки видимости сетки привязки и её подписей, UTM, точек Wiki, плашек областей, DEM и Wikimapia, а также режим раскраски треков (свойства, радуга, даты). Активная подложка и индивидуальная видимость объектов по-прежнему сохраняются прежним способом.
- Изменение переключателей сохраняется на следующем свободном тике даже без панорамирования. При восстановлении сначала выбираются подложка и камера, затем видимость; сетевым слоям не нужно загружать временную стартовую область. Ключи и кэши не относятся к снимку сессии.
- Общий алгоритм «Радуги» использует сохраняемый 64-битный seed со стабильным порядком и фазой. На одном наборе треков после открытия сессии восстанавливаются те же цвета. Свойства и экспорт треков не изменяются.
- Оба формата остаются v1, добавленное поле имеет defaults. Старые autosave и .foxy-mobile открываются со стандартными значениями. При смене или очистке комплекта видимость слоёв остаётся текущей, цветовой режим новой независимой сессии сбрасывается «по свойствам», как раньше; открытие именованной сессии восстанавливает её собственные параметры.
- Проверить: на неподвижной карте выставить произвольную комбинацию флагов и режим «Радуга», перезапустить; сохранить две именованные сессии с разными флагами/раскраской, открывать по очереди (тот же и другой комплект, без комплекта); проверить цвета, глаза объектов, старые файлы, очистку, настройки IMG и ключ Wikimapia отдельно от сессий.

### Следующие этапы

- A5.34 — глобальный поиск.


## A5.34: глобальный поиск

- Кнопка search в панели «Видимость» открывает поле над картой и прокручиваемый список результатов. Поиск использует общие алгоритмы координат, объектов сессии и регионального Garmin IMG, общий формат результатов и иконки категорий.
- Результаты содержат имя, категорию, расстояние и при наличии описание; кнопка справа раскрывает группы одноимённых объектов либо вписывает объект в экран. Выбор сохраняет окно поиска, текущий запрос и список. Для найденного объекта сессии включается видимость, выделяется объект и раскрывается соответствующая группа. Обычный переход сохраняет масштаб; выделение координат и объектов IMG обозначается временным маркером.
- Закрытие: крестик или обычное касание свободной карты. Перетаскивание и щипок не закрывают окно. Выполнение другого режима/открытие диалога закрывает поиск. Поиск не требует комплекта или активной подложки IMG.
- Индекс настроенной IMG строится фоновой задачей при первом открытии поиска и сохраняется в закрытом каталоге приложения. Исходная карта читается через открытый SAF-дескриптор; копия карты не создаётся. Индекс проверяется по отпечатку карты и параметрам классификации, при смене IMG прежний результат не применяется. Пока индекс готовится, доступны координаты и объекты сессии. Внешний сетевой геокодер не используется.
- Проверить на устройстве: координаты, имя/описание точки и трека, скрытый объект, группы IMG, вписывание в экран, несколько переходов при открытом поиске, жесты над картой и списком, закрытие, поиск без IMG, смена IMG и комплекта, повторный запуск с сохранённым индексом.


## A6.1: WPT+ и выбор WPT для FoxyUpload

- В форматах экспорта только точек есть WPT+ для «Сохранить» и «Поделиться». Выбирается существующий WPT в 10-Tracks текущего комплекта, включая вложенные каталоги (2OK). Оба действия дополняют сам файл; «Поделиться» затем открывает стандартный Android Sharesheet с завершённой, отдельной копией. Отмена выбора не изменяет файлы; отмена Sharesheet после сохранения не откатывает уже подтверждённое дополнение.
- Используется общий `foxy_services::wpt_import::append_to_wpt_file`: полные совпадения пропускаются, одинаковые имя и координаты с другими полями обновляют запись, разные имена при тех же координатах остаются отдельными точками. Несвязанные записи сохраняются; при отсутствии изменений оригинальные байты остаются неизменными. Неполностью разобранный WPT не перезаписывается. Операция показывает количество добавленных, заменённых и пропущенных точек.
- FoxyUpload при наличии выбранных точек предлагает WPT (Waypoints_YYYYMMDD.wpt по локальной дате) или WPT+ (выбор существующего WPT непосредственно в 10-Tracks, как на десктопе). При совпадении имени WPT спрашивает «Перезаписать?». Имя выбранного файла не меняется и суффикс не добавляется. При смешанном выделении треки, как прежде, готовятся отдельно в PLT. При ошибке после публикации WPT, но до сохранения PLT, сообщается о сохранённом WPT; FTP не запускается.
- Подготовка читает ограниченную (64 МиБ) приватную копию выбранного SAF-документа. Перед заменой проверяются точный каталог, имя, идентификатор и исходные байты, новая версия записывается отдельным временным документом, прежняя сохраняется под резервным именем до проверки новой. При сбое восстановления резервный WPT остаётся доступен. Принятые файлы FoxySync защищены от замены; новые локальные файлы и 2OK по-прежнему доступны. Геоданные текущей сессии не меняются.
- После локального сохранения требуется отдельное подтверждение FTP. На сервер передаётся полный подготовленный WPT под тем же именем. Общий FTP-клиент, как и прежде, выполняет DELE перед STOR, кроме пропуска имеющейся сетки GPX. Повтор передачи использует неизменяемые подготовленные файлы, не дополняя WPT повторно.
- Проверить на устройстве: новый WPT, отмена и подтверждение перезаписи, WPT+ с полным дублем/изменением полей/другим именем, повреждённый WPT, вложенный каталог для Save/Share, отмена выбора и отправки, смешанная группа, повтор FTP, защита принятого файла, сохранение без работающего FoxySync.


## A6.2: унификация сессий Android и Desktop

- Один общий кодек `foxy-core::session`, версия 4, расширение .foxy.
  Старые desktop v1–v3 и Android .foxy-mobile v1 читаются без отдельного
  нового формата записи. Подложка старого desktop-файла может потребовать
  выбора вручную, поскольку старый слот не описывал тип онлайн-карты.
- На Desktop комплект определяется по текущему комплекту с тем же именем,
  соседней с файлом сессии папке или прежнему абсолютному пути. На Android —
  по имени каталога в уже разрешённой рабочей папке. Временная копия Android
  и разрешения остаются локальными. Сетка и Wiki вложены в файл; при наличии
  настоящего комплекта применяются общие правила обновления встроенных слоёв.
- Сохраняются геометрия, свойства, видимость, ID, камера и режим раскраски с
  seed. Android нормализует исходники до путей внутри 10-Tracks, а для
  отсутствующих или неподдерживаемых путей использует логическое имя.
  При неоднозначных позициях FoxySync объекты сохраняются как обычные
  импорты; сетевые службы не запускаются автоматически.
- Автосохранение Android остаётся приватным; отдельный файл сессии не
  перезаписывается. Настольное автосохранение использует общий кодек v4.

Ручная проверка: сохранить на Desktop и открыть на Android, затем сохранить
на Android и открыть на Desktop. Проверить треки и точки (включая скрытые),
полигоны/окружности, цвета, сетку, Wiki, разные подложки и камеру. Повторить
с комплектом и без него, перезапустить оба приложения. Проверить старый
.foxy v3 и .foxy-mobile v1; убедиться, что новые сохранения имеют .foxy.


## A6.3: контекстное меню карты

В режиме Pan/Zoom короткое касание карты открывает вертикальный список:
копирование координат, создание WPT в месте касания, все видимые треки
и Area под пальцем, пользовательские точки, Wiki-метки, узлы сетки
привязки. При наличии объекта Wikimapia сохраняется доступ к его карточке.
Подложка, хронология и данные исходников не меняются. Треки ищутся общим
индексом исходной геометрии (без выбора только ближайшего); для меток
проверяются якорь и видимая подпись. Длинные списки прокручиваются.

- Первые две строки выполняют действие по короткому тачу; копирование
  использует DD. Для создания WPT необходим рабочий комплект, как и для
  существующего инструмента рисования точки.
- Треки и пользовательские точки используют единое выделение со списками:
  долгий тач переключает выделение; короткий вне существующего выделения
  сбрасывает его и оставляет список открытым; короткий на выбранном
  открывает стандартную панель команд группы. Если выделения не было,
  короткий тач открывает панель отдельного объекта.
- Справочные метки Wiki и узлы сетки не выделяются долгим тачем; их
  панель содержит координаты, копирование, центрирование, создание WPT.
- Касание карты за пределами меню закрывает меню, не снимая выделение;
  следующий тач снова выполняет поиск объектов. Pan и pinch не открывают
  меню. При смене данных или слоёв устаревшие кандидаты закрываются.
  Режим рисования, редактирование геометрии и закрытие глобального
  поиска работают по прежним правилам.

Проверка: наложить несколько треков, областей и точек, отобразить Wiki и
сетку. Проверить все комбинации длинных и коротких жестов, скроллинг,
выделение в разных участках карты, совместное выделение со списками,
копирование координат, создание WPT и панель справочного объекта.
Проверить также pinch, pan и отсутствие меню в инструментах рисования.

## A6.3a: уточнение жестов и панелей контекстного меню

- В режиме Pan/Zoom список кандидатов вызывается долгим касанием
  (500 мс, с подтверждением при отпускании пальца). Короткий тач
  закрывает меню, не снимая выделения. Сдвиг карты и pinch не открывают
  список; рисование и редактирование сохраняют прежние жесты.
- Обычная и справочная панели команд открываются рядом со списком
  кандидатов, сохраняя список и его прокрутку. При выборе другой строки
  предыдущая панель закрывается. При смене данных или камеры список
  и относящаяся к нему панель закрываются.
- Для пользовательских и Wiki-точек отдельно проверяется географический
  маркер (радиус 28 логических пикселей), даже если подпись не попадает
  в область касания. Проверка попадания в подпись сохранена.
- Создание WPT в списке кандидатов и справочной панели обозначено
  circle-plus, как в панели инструментов. Значок В центр не изменён.

## A6.3b: попадание в точки и размещение панелей

- Радиус попадания в маркер пользовательской или Wiki-точки увеличен
  с 28 до 44 логических пикселей. По-прежнему учитываются все кандидаты,
  а не только ближайшая точка.
- Упрощение треков отображается только при допустимом составе выделения.
  Для смешанного выделения треков и точек кнопка отсутствует, как и
  соответствующий слот ширины панели.
- При создании WPT из Wiki-метки или узла сетки в редактор передаются
  исходное имя и исходные координаты без округления. Для обычного
  создания по касанию остаётся стандартное имя. Пустое имя справочного
  объекта заменяется стандартным.
- Плавающие списки учитывают реальную ширину активной горизонтальной
  панели и текущий X списков (свёрнутых, раскрытых или перемещённых).
  Верхний отступ увеличивается только при горизонтальном пересечении.

## A6.3c: прокрутка списка кандидатов на карте

- Возвращён радиус маркера 28 логических пикселей: причина затруднения
  была не в поиске, а в незаметной прокрутке длинного списка.
- В списке кандидатов отведена отдельная полоса шириной 10px для
  контрастного индикатора прокрутки (та же палитра и размеры ручки,
  что в списках карт, треков и точек). При переполнении индикатор
  постоянно виден, даже без фокуса. Жест прокрутки не изменён.

## A6.4: отображение выделенных объектов на карте

- Выделение на Android (из плавающих списков или списка объектов под
  пальцем) теперь отображается на карте. Общий набор ID остаётся в Lists.
- Для треков, контуров многоугольников и окружностей используется тот же
  отдельный асинхронный слой выделения и native-кэш, что на десктопе.
  Белая обводка сохраняет текущий цвет трека и режим раскраски.
  Смена выделения не перестраивает основную геометрию, а скрытые,
  удалённые и исключённые при редактировании треки не подсвечиваются.
- Пользовательские точки на обеих платформах: белая внешняя обводка
  плашки 3px и белый ореол маркера, исходные цвета и тёмная внутренняя
  граница сохраняются. На Android флаг selected обновляется в модели
  меток независимо от геометрии, сохраняется при панорамировании
  и масштабировании; Wiki и узлы сетки не входят в выделение.
- Десктопный Slint-адаптер теперь принимает необязательный Arc<Track>
  предпросмотра вместо TrackEdit, что позволяет импортировать его
  на Android без окон свойств десктопа. Поведение выделения треков
  и предпросмотра на десктопе не меняется.

Проверка: выделить/снять выделение трека, Area и точки из каждого списка,
смешанное выделение, выделить все, поиск, скрытие/показ, очистка сессии,
редактирование геометрии и смена палитры; панорамировать и масштабировать
с выбранными объектами. На десктопе проверить белые плашки и маркеры.

## A6.5: иммерсивная навигация и компактные окна

- Android Activity скрывает только нижнюю системную панель навигации
  (API 30+: WindowInsetsController; API 24–29: immersive sticky).
  Верхний статус-бар остаётся видимым, существующие safe-area-insets
  защищают область карты и панели от системных зон и вырезов. Системные
  кнопки можно временно вызвать свайпом от края; после возвращения из
  системных диалогов и смены ориентации режим восстанавливается.
- FoxySync и Настройки стали центральными модальными панелями шириной до
  410 логических px; заголовок с явным крестиком, прокручиваемое содержимое,
  закреплённые нижние кнопки. У FoxySync Старт / Остановить и Закрыть
  располагаются справа внизу; управление ролями, подтверждение сопряжения,
  уведомления и лог сохранены. Закрытие окна не останавливает связь.
- Список точек трека и диалоги диагностики используют общее окно
  до 780×500px. Крестик остаётся в правом верхнем углу, а все действия —
  в одной нижней строке; при нехватке ширины строка прокручивается
  горизонтально. Режим показа выбранной точки на карте и возврат
  к списку остаются прежними. Алгоритмы очистки и редактирования
  не изменены.

Проверка на устройстве: портрет/ландшафт, системные панели при запуске,
возврат из SAF/Share/диалогов, открытие клавиатуры в настройках FoxySync,
оба режима FoxySync, запущенная связь при закрытии окна, все команды
таблицы и возврат с карты, диагностика и повторная очистка.

## A6.6: порядок инструментов и контекстных команд

- Согласован порядок команд мобильных и десктопных панелей; на десктопе добавлены копирование трека и выбор формата копирования координат.
- Фильтрация через ПКМ применяется к указанному треку, не меняя выделение.
- Унифицированы подписи сброса сопряжения FoxySync; уточнены размеры кнопок футера десктопного окна.

## A6.6a: иконка копирования координат

Используется оригинальная пиктограмма Lucide square-stack в списках точек обеих платформ и в мобильном меню объектов на карте. Копирование трека сохраняет прежнюю иконку.

## A6.6c: настройка загрузки онлайн-карт

По результатам замеров A6.6b сокращены интервал отправки запросов OSM HOT
(500 → 250 мс) и HTTP-таймаут OpenTopoMap.cz (30 → 10 с). Обе платформы
используют эти параметры из общего сервиса. Лимиты параллельности,
повторные попытки, паузы после 403/429 и кэширование не изменены.

## A6.6d: эксперимент с соединениями OpenTopoMap.cz

Общий XYZ-загрузчик использует отдельный HTTP-клиент для OTM.cz без пула
соединений. Остальные источники сохраняют прежний клиент и повторное
использование соединений. Таймауты, параллельность, кэш и повторы не изменены.
