//! Усі рядки інтерфейсу в одному місці (для майбутніх інших мов).

pub const TITLE: &str = "MEGA GRID";
pub const TAB_PLAY: &str = "Грати";
pub const TAB_SETTINGS: &str = "Налаштування";
pub const TAB_LOG: &str = "Лог";

pub const NICK: &str = "Нік";
pub const NICK_HINT: &str = "3–16 символів: латинські літери, цифри, _";
pub const PLAY: &str = "Грати";
pub const CANCEL: &str = "Скасувати";
pub const PLAY_OFFLINE: &str = "Грати без оновлення";
pub const GAME_RUNNING: &str = "Гра запущена";
pub const PACK_VERSION: &str = "Збірка";
pub const PROFILE: &str = "Профіль";
pub const CHANGELOG: &str = "Що нового";
pub const CUSTOM_MODS: &str = "Власні моди";
pub const DISABLE: &str = "Вимкнути";
pub const CUSTOM_MODS_HINT: &str = "Ці файли не з збірки. Лаунчер їх не видаляє.";

pub const UPDATE_AVAILABLE: &str = "Є оновлення лаунчера";
pub const UPDATE_NOW: &str = "Оновити";
pub const UPDATE_REQUIRED: &str = "Потрібне оновлення лаунчера: гру заблоковано, доки не оновите.";

pub const CHOOSE_PROFILE: &str = "Оберіть профіль";
pub const MAY_LAG: &str = "Може лагати на цьому ПК";
pub const CHOOSE: &str = "Обрати";

pub const MANUAL_TITLE: &str = "Потрібне ручне завантаження";
pub const MANUAL_HINT: &str =
    "Автор забороняє стороннє завантаження цих файлів. Завантажте їх у браузері; лаунчер знайде файли в папці «Завантаження» сам.";
pub const OPEN_PAGE: &str = "Відкрити сторінку";

pub const CRASH_TITLE: &str = "Гра вилетіла";
pub const OPEN_CRASH: &str = "Відкрити crash-report";
pub const COPY_LOG: &str = "Скопіювати лог";
pub const CLOSE: &str = "Закрити";

pub const MEMORY: &str = "Пам'ять, МБ";
pub const EXTRA_JVM: &str = "Додаткові JVM-аргументи";
pub const RESOLUTION: &str = "Роздільність вікна гри";
pub const AFTER_LAUNCH: &str = "Після запуску гри";
pub const AFTER_MIN: &str = "Згорнути лаунчер";
pub const AFTER_CLOSE: &str = "Закрити лаунчер";
pub const AFTER_KEEP: &str = "Нічого не робити";
pub const PARALLEL: &str = "Паралельні завантаження";
pub const OPEN_FOLDER: &str = "Відкрити папку гри";
pub const VERIFY_ALL: &str = "Перевірити всі файли";
pub const RESET_CONFIGS: &str = "Скинути конфіги збірки";
pub const RESET_CONFIRM: &str = "Це перезапише ваші налаштування збірки (options.txt, config/…). Продовжити?";
pub const YES: &str = "Так";
pub const NO: &str = "Ні";

pub const COPY_ALL: &str = "Скопіювати все";
pub const CLEAR: &str = "Очистити";

pub fn stage_idle() -> &'static str {
    "Готово до запуску"
}

pub fn fmt_bytes(b: u64) -> String {
    const U: [&str; 4] = ["Б", "КБ", "МБ", "ГБ"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} Б") } else { format!("{v:.1} {}", U[i]) }
}

pub fn fmt_eta(s: u64) -> String {
    if s >= 3600 {
        format!("{}г {}хв", s / 3600, s % 3600 / 60)
    } else if s >= 60 {
        format!("{}хв {}с", s / 60, s % 60)
    } else {
        format!("{s}с")
    }
}
