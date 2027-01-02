//! The language of the system's own words (`metallium_window::lang`): the buttons of questions, the menu of a text field, the date and time pickers, the names of
//! days and months. It goes with the look ([`Theme::lang`]), which every program is given; a program puts its own words in a [`Words`] table.
use core::sync::atomic::{AtomicU8, Ordering};
pub use metallium_window_proto::Lang;

static LANG: AtomicU8 = AtomicU8::new(0);

/// Write the system's words in `lang` from now on, in this program (a [`crate::ui::Frame`] does it from its look).
pub fn set(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    Lang::from_u8(LANG.load(Ordering::Relaxed))
}

/// Words in the other languages, by the English: German, French, Spanish, Dutch.
pub type Words<'a> = [(&'a str, [&'a str; 4])];

/// `english` in `lang` from `words`; itself when the table has it not, or the language is English.
pub fn pick<'a>(words: &Words<'a>, lang: Lang, english: &'a str) -> &'a str {
    match (lang as usize).checked_sub(1) {
        Some(i) => words.iter().find(|w| w.0 == english).map_or(english, |w| w.1[i]),
        None => english,
    }
}

/// `english` in the current language, from a program's own table.
pub fn word<'a>(words: &Words<'a>, english: &'a str) -> &'a str {
    pick(words, current(), english)
}

/// One of the system's own words in the current language.
pub fn tr(english: &'static str) -> &'static str {
    pick(&SYSTEM, current(), english)
}

const SYSTEM: [(&str, [&str; 4]); 34] = [
    ("OK", ["OK", "OK", "Aceptar", "OK"]),
    ("Cancel", ["Abbrechen", "Annuler", "Cancelar", "Annuleren"]),
    ("Done", ["Fertig", "Terminé", "Listo", "Gereed"]),
    ("Cut", ["Ausschneiden", "Couper", "Cortar", "Knippen"]),
    ("Copy", ["Kopieren", "Copier", "Copiar", "Kopiëren"]),
    ("Paste", ["Einfügen", "Coller", "Pegar", "Plakken"]),
    ("Select all", ["Alles auswählen", "Tout sélectionner", "Seleccionar todo", "Alles selecteren"]),
    ("Clear", ["Löschen", "Effacer", "Borrar", "Wissen"]),
    ("Date", ["Datum", "Date", "Fecha", "Datum"]),
    ("Time", ["Uhrzeit", "Heure", "Hora", "Tijd"]),
    ("Hue", ["Farbton", "Teinte", "Tono", "Tint"]),
    ("Saturation", ["Sättigung", "Saturation", "Saturación", "Verzadiging"]),
    ("Brightness", ["Helligkeit", "Luminosité", "Brillo", "Helderheid"]),
    ("Search", ["Suchen", "Rechercher", "Buscar", "Zoeken"]),
    ("January", ["Januar", "janvier", "enero", "januari"]),
    ("February", ["Februar", "février", "febrero", "februari"]),
    ("March", ["März", "mars", "marzo", "maart"]),
    ("April", ["April", "avril", "abril", "april"]),
    ("May", ["Mai", "mai", "mayo", "mei"]),
    ("June", ["Juni", "juin", "junio", "juni"]),
    ("July", ["Juli", "juillet", "julio", "juli"]),
    ("August", ["August", "août", "agosto", "augustus"]),
    ("September", ["September", "septembre", "septiembre", "september"]),
    ("October", ["Oktober", "octobre", "octubre", "oktober"]),
    ("November", ["November", "novembre", "noviembre", "november"]),
    ("December", ["Dezember", "décembre", "diciembre", "december"]),
    ("Sunday", ["Sonntag", "dimanche", "domingo", "zondag"]),
    ("Monday", ["Montag", "lundi", "lunes", "maandag"]),
    ("Tuesday", ["Dienstag", "mardi", "martes", "dinsdag"]),
    ("Wednesday", ["Mittwoch", "mercredi", "miércoles", "woensdag"]),
    ("Thursday", ["Donnerstag", "jeudi", "jueves", "donderdag"]),
    ("Friday", ["Freitag", "vendredi", "viernes", "vrijdag"]),
    ("Saturday", ["Samstag", "samedi", "sábado", "zaterdag"]),
    ("No results", ["Keine Treffer", "Aucun résultat", "Sin resultados", "Geen resultaten"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_found_in_its_language_or_stays_english() {
        assert_eq!(pick(&SYSTEM, Lang::En, "Cancel"), "Cancel");
        assert_eq!(pick(&SYSTEM, Lang::De, "Cancel"), "Abbrechen");
        assert_eq!(pick(&SYSTEM, Lang::Nl, "Saturday"), "zaterdag");
        assert_eq!(pick(&SYSTEM, Lang::Fr, "Nothing like it"), "Nothing like it");
        // (every word can be written with the fonts)
        for (_, all) in SYSTEM {
            for c in all.concat().chars() {
                assert!(c == ' ' || c.is_alphabetic(), "{c}");
                assert!((c as u32) < 0x100, "{c}");
            }
        }
    }
}
