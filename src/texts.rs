//! Everything the bot says, in one place.

/// HTML.
pub const ABOUT: &str = "🛠 <b>Бот-мультитул для груп</b>\n\n\
/tag_all — тегнути всіх учасників\n\
/tag_all_without_msg — тегнути всіх без повідомлення\n\
/set_tag_msg — змінити повідомлення для тегування\n\
/rmkb — прибрати клавіатуру, яку залишив інший бот\n\
/dl — завантажити відео чи фото з TikTok, Instagram або Pinterest\n\n\
Посилання на TikTok, Instagram чи Pinterest у чаті я сам перетворюю на відео або фото.\n\n\
Суми з валютою — «50 баксів», «100€», «2к грн», «0.1 btc» — переводжу в гривні, долари, \
євро, фунти та злоті за поточним курсом.\n\n\
Автор: @v_hlumak · <a href=\"https://github.com/hlumak/ultra-telegram-bot\">GitHub</a>";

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

pub const REMOVE_BUTTON: &str = "🗑 Видалити";
pub const CANNOT_REMOVE: &str = "Це повідомлення вже не вдасться прибрати.";
