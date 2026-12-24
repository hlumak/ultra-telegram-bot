//! Everything the bot says, in one place.

/// HTML.
pub const ABOUT: &str = "🛠 <b>Бот-мультитул для груп</b>\n\n\
/tag_all — тегнути всіх учасників\n\
/tag_all_without_msg — тегнути всіх без повідомлення\n\
/set_tag_msg — змінити повідомлення для тегування\n\
/rmkb — прибрати клавіатуру, яку залишив інший бот\n\
/dl — завантажити відео чи фото з TikTok, Instagram або Pinterest\n\
/music — знайти пісню за назвою й надіслати її сюди\n\
/q — зробити стікер-цитату з повідомлення (у відповідь на нього); \
/q 3 — разом із двома наступними, /q 3 2 — три без другого\n\
/qs, /qd — додати стікер-цитату до паку групи або прибрати з нього\n\n\
Посилання на TikTok, Instagram чи Pinterest у чаті я сам перетворюю на відео або фото.\n\n\
🎲 !інфа [текст] — вірогідність події у відсотках\n\
!хто [текст] — обрати будь-кого з учасників\n\
!сватаємо, !шиперимо — обрати двох учасників\n\
!відповідь [текст] — «так» чи «ні»\n\
/leave_join_random — вийти з рандому або повернутися\n\n\
Суми з валютою — «50 баксів», «100€», «2к грн», «0.1 btc» — переводжу в гривні, долари, \
євро, фунти та злоті за поточним курсом.\n\n\
Автор: @v_hlumak · <a href=\"https://github.com/hlumak/ultra-telegram-bot\">GitHub</a>";

/// HTML. A line of `ABOUT` for a bot that has Трохим in it.
const ABOUT_TALK: &str = "💬 Трохим — покличте його на ім'я або дайте відповідь на його \
повідомлення, і він скаже, що думає. Він записує, що пишуть у чаті, щоб потім згадати, коли \
спитаєте.";

/// HTML. A line of `ABOUT` for a bot that has the game of UNO in it.
const ABOUT_UNO: &str = "🃏 /uno — зіграти в УНО всією групою";

/// `ABOUT`, with the lines about what only some bots have before the author's.
pub fn about(with_talk: bool, with_uno: bool) -> String {
    const AUTHOR: &str = "\n\nАвтор:";
    [(with_uno, ABOUT_UNO), (with_talk, ABOUT_TALK)]
        .into_iter()
        .filter(|(there, _)| *there)
        .fold(ABOUT.to_owned(), |about, (_, line)| {
            about.replacen(AUTHOR, &format!("\n\n{line}{AUTHOR}"), 1)
        })
}

/// Whether `text` is what `about` says, as a chat shows it: without the markup.
pub fn is_about(text: &str) -> bool {
    text.starts_with("🛠 Бот-мультитул для груп")
}

pub const KEYBOARD_REMOVED: &str = "⌨️ Клавіатуру прибрано";

pub const GROUP_ONLY: &str = "Цю команду можна використовувати тільки в групі!";
pub const DEFAULT_TAG_TEXT: &str = "Тегаю всіх";
pub const NO_MEMBERS: &str = "Не вдалося отримати список учасників.";
pub const TAGGING_NOT_CONFIGURED: &str =
    "Тегування не налаштоване: власнику бота треба додати API_ID та API_HASH.";

pub const SEND_TAG_MESSAGE: &str = "Напишіть повідомлення, скиньте стікер, гіфку, відео, фото, \
аудіо або голосове повідомлення для тегування в групі.";
pub const UNSUPPORTED_TAG_MESSAGE: &str =
    "Надішліть текст, стікер, гіфку, відео, фото, аудіо, документ або голосове повідомлення.";
pub const TAG_MESSAGE_UPDATED: &str = "Повідомлення для тегування оновлено.";
pub const TAG_MESSAGE_UPDATE_FAILED: &str = "Помилка при оновленні повідомлення.";
pub const NO_PENDING_REQUEST: &str = "Немає активного запиту на оновлення повідомлення.";
pub const TAG_SETUP_ANONYMOUS: &str = "Ви пишете анонімно, від імені групи, тож написати вам \
    особисто я не можу. Надішліть /set_tag_msg у відповідь на повідомлення, яким треба тегувати.";
pub const START_BOT_FIRST: &str = "Спершу запустіть мене: натисніть кнопку нижче, а потім «Start» — \
і я одразу попрошу нове повідомлення для тегування.";
pub const START_BOT_BUTTON: &str = "🚀 Запустити бота";
pub const TRY_LATER: &str = "Сталася помилка. Спробуйте пізніше.";

pub const DOWNLOAD_FAILED: &str = "Не вдалося це завантажити 😔";
pub const FILE_TOO_LARGE: &str = "Файл завеликий: Telegram приймає від ботів до 50 МБ.";
pub const REGION_BLOCKED: &str = "TikTok не показує цей допис у регіоні, де працює бот 🌍";
pub const LOGIN_REQUIRED: &str =
    "Цей допис видно лише після входу в акаунт, тож я його не дістану 🔒";
pub const DOWNLOAD_USAGE: &str = "Додайте посилання на допис із TikTok, Instagram або Pinterest: \
    /dl https://vm.tiktok.com/…";
pub const DOWNLOADS_UNAVAILABLE: &str = "Завантаження зараз недоступне.";

pub const MUSIC_USAGE: &str =
    "Напишіть після команди назву пісні чи виконавця: /music lady gaga the dead dance";
/// `{query}` is what was searched for.
pub const MUSIC_PICK: &str = "🎵 «{query}» — оберіть пісню:";
/// `{query}` is what was searched for.
pub const MUSIC_NOT_FOUND: &str = "За запитом «{query}» нічого не знайшлося 😔";
pub const MUSIC_SEARCH_FAILED: &str = "Пошук музики зараз не працює. Спробуйте пізніше.";
pub const MUSIC_CLOSE_BUTTON: &str = "✖ Закрити";
/// `{song}` is the song that was picked.
pub const MUSIC_LOADING: &str = "⏳ Завантажую: {song}";
pub const MUSIC_ALREADY_LOADING: &str = "Уже завантажую, зачекайте трохи…";
pub const MUSIC_LIST_EXPIRED: &str = "Цей список застарів. Надішліть /music ще раз.";
/// `{song}` is the song that was picked.
pub const MUSIC_FAILED: &str = "Не вдалося завантажити: {song} 😔";
/// `{song}` is the song that was picked.
pub const MUSIC_TOO_LARGE: &str = "Файл завеликий: {song}. Telegram приймає від ботів до 50 МБ.";
/// `{song}` is the song that was picked.
pub const MUSIC_REFUSED: &str =
    "YouTube не пускає сервер бота, а на SoundCloud цієї пісні повністю немає 🚧 {song}";
/// Under a song that did not come from where the list of songs did.
pub const MUSIC_FROM_SOUNDCLOUD: &str = "☁️ Версія з SoundCloud";
/// `{song}` is the song that was picked.
pub const MUSIC_LOCKED: &str =
    "Цю пісню джерело не віддає без входу в акаунт або в регіоні бота 🔒 {song}";

pub const REMOVE_BUTTON: &str = "🗑 Видалити";
pub const CANNOT_REMOVE: &str = "Це повідомлення вже не вдасться прибрати.";

pub const GAMES_NOT_CONFIGURED: &str =
    "Вибір учасників не налаштований: власнику бота треба додати API_ID та API_HASH.";
pub const NOT_ENOUGH_PLAYERS: &str = "Замало учасників для рандому.";
pub const LEFT_GAMES: &str =
    "Вас прибрано зі списку для рандому. Щоб повернутися, надішліть /leave_join_random ще раз.";
pub const JOINED_GAMES: &str = "Ви знову у списку для рандому.";

pub const QUOTE_USAGE: &str = "Надішліть /q у відповідь на повідомлення, з якого зробити стікер. \
/q 3 — разом із двома наступними, /q -3 — із двома попередніми, \
/q 3 2 — три повідомлення без другого.";
pub const QUOTE_FAILED: &str = "Не вдалося зробити стікер 😔";
pub const QUOTED_PHOTO: &str = "🖼 Фото";
pub const QUOTED_VIDEO: &str = "🎬 Відео";
pub const QUOTED_ANIMATION: &str = "🎞 GIF";
pub const QUOTED_STICKER: &str = "Стікер";
pub const QUOTED_VIDEO_NOTE: &str = "📹 Відеоповідомлення";
pub const QUOTED_AUDIO: &str = "🎵 Аудіо";
pub const QUOTED_DOCUMENT: &str = "📎 Файл";
pub const QUOTED_LOCATION: &str = "📍 Геопозиція";
pub const QUOTED_OTHER_KIND: &str = "Повідомлення";
/// Written over the corner of a GIF.
pub const QUOTED_GIF: &str = "GIF";
/// The units a file is measured in, each 1024 of the one before.
pub const UNITS: [&str; 4] = ["Б", "КБ", "МБ", "ГБ"];

pub const SAVE_USAGE: &str = "Надішліть /qs у відповідь на стікер-цитату, яку я зробив. \
Можна обрати емодзі: /qs 💜";
pub const SAVE_FAILED: &str = "Не вдалося додати стікер до паку. Якщо пак ще не створено, \
спершу запустіть мене в особистих повідомленнях і спробуйте ще раз.";
/// HTML; `{link}` is the address of the pack.
pub const SAVED: &str = "Додано до <a href=\"{link}\">стікерпаку групи</a> ✨";
pub const DROP_USAGE: &str = "Надішліть /qd у відповідь на стікер зі стікерпаку цієї групи.";
pub const DROPPED: &str = "Стікер прибрано з паку.";
pub const DROP_FAILED: &str = "Не вдалося прибрати стікер з паку.";
pub const PACK_TITLE: &str = "цитати";
pub const PACK_TITLE_ALONE: &str = "Цитати";

pub const UNO_UNAVAILABLE: &str = "УНО зараз недоступне. Спробуйте трохи пізніше.";
/// HTML.
pub const UNO_TITLE: &str = "🃏 <b>УНО</b>";
pub const UNO_NOBODY_YET: &str = "За столом поки нікого. Приєднуйтесь!";
pub const UNO_GATHERING: &str = "Збираємо гравців:";
pub const UNO_PLAYING: &str = "Гра триває:";
pub const UNO_FINISHED: &str = "Гру завершено:";
pub const UNO_OVER: &str = "Гру завершено.";
pub const UNO_NOBODY_STARTED: &str = "Гру так і не почали.";
/// Follows the name of a player who left before the end.
pub const UNO_LEFT: &str = "поза грою";
pub const UNO_JOIN_BUTTON: &str = "🃏 Приєднатися";
pub const UNO_OPEN_BUTTON: &str = "🃏 Відкрити гру";
pub const UNO_AGAIN_BUTTON: &str = "🔁 Зіграти ще";

/// "3 карти".
pub fn cards(count: u32) -> String {
    let word = match (count % 10, count % 100) {
        (_, 11..=14) => "карт",
        (1, _) => "карта",
        (2..=4, _) => "карти",
        _ => "карт",
    };
    format!("{count} {word}")
}

pub const ACCESS_BY_APPROVAL: &str = "Бот працює лише з дозволу власника. \
Я передав йому ваш запит і напишу, щойно він відповість.";
/// HTML; `{title}` is the name of the group.
pub const GROUP_ASKS: &str = "🆕 Група «{title}» хоче користуватися ботом.";
/// HTML; `{who}` is the person who added the bot.
pub const ADDED_BY: &str = "Додав: {who}";
/// HTML; `{who}` is the person.
pub const PERSON_ASKS: &str = "🆕 {who} хоче користуватися ботом.";
pub const ALLOW_BUTTON: &str = "✅ Дозволити";
pub const DENY_BUTTON: &str = "🚫 Відхилити";
pub const DENY_AND_LEAVE_BUTTON: &str = "🚫 Відхилити й вийти";
pub const ACCESS_GRANTED: &str = "✅ Доступ надано. Надішліть /about, щоб побачити, що я вмію.";
/// HTML; `{title}` is the group or the person.
pub const ALLOWED_VERDICT: &str = "✅ Дозволено: {title}";
/// HTML; `{title}` is the group or the person.
pub const DENIED_VERDICT: &str = "🚫 Відхилено: {title}";
pub const STALE_REQUEST: &str = "Цей запит уже неактуальний.";

/// HTML.
pub const PANEL_TITLE: &str = "🔐 <b>Адмін-панель</b>";
pub const MENU_PENDING: &str = "⏳ Запити";
pub const MENU_GROUPS: &str = "👥 Групи";
pub const MENU_PEOPLE: &str = "👤 Люди";
pub const MENU_DENIED: &str = "🚫 Відхилені";
pub const MENU_STATUS: &str = "ℹ️ Стан бота";
pub const BACK_TO_MENU: &str = "⬅ Меню";
pub const SECTION_EMPTY: &str = "Тут поки порожньо.";
pub const REMOVED: &str = "Прибрано.";

/// HTML; `{id}` is the id of the chat.
pub const CHAT_ID: &str = "ID: <code>{id}</code>";
/// `{date}` is the day the chat came to stand so.
pub const STANDS_PENDING: &str = "⏳ Чекає на рішення з {date}";
/// `{date}` is the day the chat came to stand so.
pub const STANDS_ALLOWED: &str = "✅ Дозволено з {date}";
/// `{date}` is the day the chat came to stand so.
pub const STANDS_DENIED: &str = "🚫 Відхилено з {date}";
pub const HAS_TAG_MESSAGE: &str = "Повідомлення для тегування: є";
pub const NO_TAG_MESSAGE: &str = "Повідомлення для тегування: немає";
/// HTML; `{link}` is the address of the pack.
pub const HAS_PACK: &str = "Стікерпак: <a href=\"{link}\">відкрити</a>";
pub const NO_PACK: &str = "Стікерпак: немає";
/// `{count}` is how many.
pub const HOLDS_SAID: &str = "Повідомлень у пам'яті Трохима: {count}";
pub const REMOVE_BUTTON_PERSON: &str = "🗑 Прибрати зі списку";
pub const REMOVE_AND_LEAVE_BUTTON: &str = "🗑 Прибрати й вийти";
pub const BACK: &str = "⬅ Назад";
/// HTML; `{title}` is the name of the group.
pub const CONFIRM_REMOVAL: &str = "Прибрати групу «{title}»? Бот вийде з неї.";
pub const CONFIRM_YES: &str = "Так, прибрати";
pub const CONFIRM_NO: &str = "Скасувати";

/// HTML.
pub const STATUS_TITLE: &str = "ℹ️ <b>Стан бота</b>";
/// `{version}` is the version of the bot.
pub const STATUS_VERSION: &str = "Версія: {version}";
pub const DOWNLOADS_ON: &str = "Завантаження: працюють ✅";
pub const DOWNLOADS_OFF: &str = "Завантаження: вимкнені ❌";
pub const MEMBERS_ON: &str = "Тегування й рандом: працюють ✅";
pub const MEMBERS_OFF: &str = "Тегування й рандом: не налаштовані ❌";
/// What the owner's own `/` menu says about `/admin`.
pub const ADMIN_COMMAND: &str = "Адмін-панель";
