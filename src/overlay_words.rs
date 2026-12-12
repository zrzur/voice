//! The overlay's words in the seven languages Zrzur speaks (en, ar, de, fr,
//! es, ru, zh-Hans). The language is the computer's; ZRZUR_LANG=ar (or
//! another code) picks one for testing.

use crate::OverlayWords;

/// The languages, in the order of each row of `TABLE`
pub const LANGS: [&str; 7] = ["en", "ar", "de", "fr", "es", "ru", "zh-Hans"];

/// One row per word: the same order as `LANGS`. `{name}` is filled in.
const TABLE: &[(&str, [&str; 7])] = &[
    ("voice", ["Voice", "الصوت", "Sprache", "Vocal", "Voz", "Голос", "语音"]),
    ("notes", ["Notifications", "الإشعارات", "Benachrichtigungen", "Notifications", "Notificaciones", "Уведомления", "通知"]),
    ("chat", ["Chat", "الدردشة", "Chat", "Discussion", "Chat", "Чат", "聊天"]),
    ("connected", ["Voice connected", "متصل صوتيًا", "Sprache verbunden", "Vocal connecté", "Voz conectada", "Голос подключён", "语音已连接"]),
    ("mute", ["Mute", "كتم الصوت", "Stummschalten", "Couper le micro", "Silenciar", "Выключить микрофон", "静音"]),
    ("unmute", ["Unmute", "إلغاء الكتم", "Stummschaltung aufheben", "Réactiver le micro", "Activar micrófono", "Включить микрофон", "取消静音"]),
    ("deafen", ["Deafen", "كتم السماعة", "Ton aus", "Mettre en sourdine", "Ensordecer", "Выключить звук", "关闭声音"]),
    ("undeafen", ["Undeafen", "تشغيل السماعة", "Ton an", "Rétablir le son", "Dejar de ensordecer", "Включить звук", "开启声音"]),
    ("share", ["Share your screen", "شارك شاشتك", "Bildschirm teilen", "Partager l'écran", "Compartir pantalla", "Показать экран", "共享屏幕"]),
    ("stop-share", ["Stop sharing", "أوقف المشاركة", "Teilen beenden", "Arrêter le partage", "Dejar de compartir", "Остановить показ", "停止共享"]),
    ("leave", ["Leave the call", "غادر المكالمة", "Anruf verlassen", "Quitter l'appel", "Salir de la llamada", "Покинуть звонок", "离开通话"]),
    ("back", ["Back to the game", "ارجع للعبة", "Zurück zum Spiel", "Retour au jeu", "Volver al juego", "Вернуться в игру", "返回游戏"]),
    ("settings", ["Settings", "الإعدادات", "Einstellungen", "Paramètres", "Ajustes", "Настройки", "设置"]),
    ("pin", ["Keep over the game", "أبقِه فوق اللعبة", "Über dem Spiel lassen", "Garder sur le jeu", "Mantener sobre el juego", "Оставить поверх игры", "在游戏上保留"]),
    ("unpin", ["Only while open", "فقط والطبقة مفتوحة", "Nur wenn geöffnet", "Seulement ouvert", "Solo al abrir", "Только когда открыто", "仅在打开时"]),
    ("speaking-only", ["Only who is speaking", "فقط من يتكلم", "Nur wer spricht", "Seulement qui parle", "Solo quien habla", "Только говорящие", "仅显示正在说话的人"]),
    ("bigger", ["Bigger", "أكبر", "Größer", "Plus grand", "Más grande", "Крупнее", "更大"]),
    ("toasts", ["Show new messages", "اعرض الرسائل الجديدة", "Neue Nachrichten zeigen", "Afficher les nouveaux messages", "Mostrar mensajes nuevos", "Показывать новые сообщения", "显示新消息"]),
    ("reset", ["Back to its place", "أعده لمكانه", "An seinen Platz", "Remettre à sa place", "Volver a su sitio", "Вернуть на место", "恢复位置"]),
    ("no-notes", ["New messages show here", "الرسائل الجديدة تظهر هنا", "Neue Nachrichten erscheinen hier", "Les nouveaux messages s'affichent ici", "Los mensajes nuevos aparecen aquí", "Новые сообщения появятся здесь", "新消息会显示在这里"]),
    ("no-chat", ["No messages yet", "لا رسائل بعد", "Noch keine Nachrichten", "Pas encore de messages", "Aún no hay mensajes", "Сообщений пока нет", "还没有消息"]),
    ("cant-send", ["You can't write here", "لا يمكنك الكتابة هنا", "Du kannst hier nicht schreiben", "Vous ne pouvez pas écrire ici", "No puedes escribir aquí", "Вы не можете писать здесь", "你不能在这里发消息"]),
    ("message", ["Message {name}", "راسل {name}", "Nachricht an {name}", "Écrire à {name}", "Escribir a {name}", "Написать в {name}", "发消息到 {name}"]),
    ("volume", ["Volume", "مستوى الصوت", "Lautstärke", "Volume", "Volumen", "Громкость", "音量"]),
    ("silence", ["Mute for me", "اكتمه عندي", "Für mich stumm", "Couper pour moi", "Silenciar para mí", "Заглушить для меня", "为我静音"]),
    ("unsilence", ["Hear again", "اسمعه مجددًا", "Wieder hören", "Réentendre", "Volver a oír", "Снова слышать", "重新收听"]),
    ("more", ["+{name} more", "+{name} آخرون", "+{name} weitere", "+{name} de plus", "+{name} más", "ещё +{name}", "还有 {name} 人"]),
    ("you", ["you", "أنت", "du", "vous", "tú", "вы", "你"]),
    ("hint", ["{name} or Esc to go back to the game", "{name} أو Esc للرجوع إلى اللعبة", "{name} oder Esc: zurück zum Spiel", "{name} ou Échap pour revenir au jeu", "{name} o Esc para volver al juego", "{name} или Esc — вернуться в игру", "按 {name} 或 Esc 返回游戏"]),
];

/// The language to use: ZRZUR_LANG, else the computer's, else English
pub fn language() -> &'static str {
    let wanted = std::env::var("ZRZUR_LANG").ok().or_else(sys_locale::get_locale).unwrap_or_default();
    pick(&wanted)
}

/// The best of ours for a language tag ("ar-SA" → "ar", "zh-CN" → "zh-Hans")
pub fn pick(tag: &str) -> &'static str {
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let main = tag.split('-').next().unwrap_or_default();
    match main {
        "ar" => "ar",
        "de" => "de",
        "fr" => "fr",
        "es" => "es",
        "ru" => "ru",
        // Chinese is written in simplified characters (Taiwan's and Hong
        // Kong's traditional ones would read it too)
        "zh" => "zh-Hans",
        _ => "en",
    }
}

pub fn is_rtl(lang: &str) -> bool {
    lang == "ar"
}

/// A word in a language (English when the word or language is unknown)
pub fn word(lang: &str, key: &str) -> &'static str {
    let at = LANGS.iter().position(|l| *l == lang).unwrap_or(0);
    TABLE.iter().find(|(k, _)| *k == key).map(|(_, row)| row[at]).unwrap_or("")
}

/// All of them for the window
pub fn words(lang: &str) -> OverlayWords {
    let w = |k| word(lang, k).into();
    OverlayWords {
        voice: w("voice"),
        notes: w("notes"),
        chat: w("chat"),
        connected: w("connected"),
        mute: w("mute"),
        unmute: w("unmute"),
        deafen: w("deafen"),
        undeafen: w("undeafen"),
        share: w("share"),
        stop_share: w("stop-share"),
        leave: w("leave"),
        back: w("back"),
        settings: w("settings"),
        pin: w("pin"),
        unpin: w("unpin"),
        speaking_only: w("speaking-only"),
        bigger: w("bigger"),
        toasts: w("toasts"),
        reset: w("reset"),
        no_notes: w("no-notes"),
        no_chat: w("no-chat"),
        cant_send: w("cant-send"),
        message: w("message"),
        volume: w("volume"),
        silence: w("silence"),
        unsilence: w("unsilence"),
        more: w("more"),
        you: w("you"),
        hint: w("hint"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_in_every_language() {
        for (key, row) in TABLE {
            for (i, text) in row.iter().enumerate() {
                assert!(!text.trim().is_empty(), "{key} is empty in {}", LANGS[i]);
            }
            // the filled-in name stays in every language that has it in English
            if row[0].contains("{name}") {
                assert!(row.iter().all(|t| t.contains("{name}")), "{key} lost {{name}}");
            }
        }
        // no word twice
        let mut keys: Vec<_> = TABLE.iter().map(|(k, _)| *k).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), TABLE.len());
    }

    #[test]
    fn languages_are_picked_from_tags() {
        assert_eq!(pick("ar-SA"), "ar");
        assert_eq!(pick("de_DE"), "de");
        assert_eq!(pick("zh-CN"), "zh-Hans");
        assert_eq!(pick("zh-Hant-TW"), "zh-Hans");
        assert_eq!(pick("RU"), "ru");
        assert_eq!(pick("pt-BR"), "en");
        assert_eq!(pick(""), "en");
        assert!(is_rtl("ar") && !is_rtl("en"));
    }

    #[test]
    fn unknown_words_and_languages_fall_back() {
        assert_eq!(word("xx", "voice"), "Voice");
        assert_eq!(word("ar", "voice"), "الصوت");
        assert_eq!(word("en", "nothing"), "");
    }
}
