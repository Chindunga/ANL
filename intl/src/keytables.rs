//! Made by scripts/gen-layouts.py from the X11 keyboard data; not edited by hand.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Us, Gb, De, Fr, Dvorak, Intl, Es, Latam, It, Pt, Br, Ch, ChFr, Be, Ca, Se, No, Dk, Pl, Cz, Hu, Tr, Gr, Ru, Ua, Ar, He }

/// A layout's id, what stands for it on the bar, its name in its own language and in English, and what each key (`layout::KEYS`) types: alone, with Shift, with AltGr.
/// A space: nothing. A combining mark: a dead key.
pub(crate) struct Table { pub id: &'static str, pub sign: &'static str, pub label: &'static str, pub english: &'static str, pub keys: [&'static str; 3] }

pub(crate) const TABLES: [Table; 27] = [
    Table { id: "us", sign: "US", label: "English (US)", english: "English (US)", keys: [
        "`1234567890-=qwertyuiop[]asdfghjkl;'\\<zxcvbnm,./",
        "~!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"|>ZXCVBNM<>?",
        "                                     |",
    ] },
    Table { id: "gb", sign: "GB", label: "English (UK)", english: "English (UK)", keys: [
        "`1234567890-=qwertyuiop[]asdfghjkl;'#\\zxcvbnm,./",
        "¬!\"£$%^&*()_+QWERTYUIOP{}ASDFGHJKL:@~|ZXCVBNM<>?",
        "|¹²³€½¾{[]}\\\u{327}@ſe¶ŧ←↓→øþ\u{308}\u{303}æßðđŋħ ĸł\u{301}\u{302}\u{300}|«»¢„“”µ•·",
    ] },
    Table { id: "de", sign: "DE", label: "Deutsch", english: "German", keys: [
        "\u{302}1234567890ß\u{301}qwertzuiopü+asdfghjklöä#<yxcvbnm,.-",
        "°!\"§$%&/()=?\u{300}QWERTZUIOPÜ*ASDFGHJKLÖÄ'>YXCVBNM;:_",
        "′¹²³¼½¬{[]}\\\u{327}@ſ€¶ŧ←↓→øþ\u{308}~æſðđŋħ ĸł\u{30B}\u{302}’|»«¢„“”µ·…–",
    ] },
    Table { id: "fr", sign: "FR", label: "Français", english: "French", keys: [
        "²&é\"'(-è_çà)=azertyuiop\u{302}$qsdfghjklmù*<wxcvbn,;:!",
        " 1234567890°+AZERTYUIOP\u{308}£QSDFGHJKLM%µ>WXCVBN?./§",
        "  ~#{[|`\\^@]}  €        ¤            |",
    ] },
    Table { id: "dvorak", sign: "DV", label: "English (Dvorak)", english: "English (Dvorak)", keys: [
        "`1234567890[]',.pyfgcrl/=aoeuidhtns-\\<;qjkxbmwvz",
        "~!@#$%^&*(){}\"<>PYFGCRL?+AOEUIDHTNS_|>:QJKXBMWVZ",
        "\u{300}     \u{302}  \u{300}  \u{303}\u{301}\u{327}\u{307}                     |\u{328}",
    ] },
    Table { id: "intl", sign: "INT", label: "English (International)", english: "English (US, dead keys)", keys: [
        "\u{300}1234567890-=qwertyuiop[]asdfghjkl;\u{301}\\\\zxcvbnm,./",
        "\u{303}!@#$%\u{302}&*()_+QWERTYUIOP{}ASDFGHJKL:\u{308}||ZXCVBNM<>?",
        "`¡²³¤€¼½¾‘’¥×äåé®þüúíóö«»áßðëghïœø¶'¬\\æ·©vbñµç\u{307}¿",
    ] },
    Table { id: "es", sign: "ES", label: "Español", english: "Spanish", keys: [
        "º1234567890'¡qwertyuiop\u{300}+asdfghjklñ\u{301}ç<zxcvbnm,.-",
        "ª!\"·$%&/()=?¿QWERTYUIOP\u{302}*ASDFGHJKLÑ\u{308}Ç>ZXCVBNM;:_",
        "\\|@#~½¬{[]}\\\u{327}@ſ€¶ŧ←↓→øþ[]æßðđŋħ ĸł\u{303}{}|«»¢„“”µ•·",
    ] },
    Table { id: "latam", sign: "LAT", label: "Español (Latinoamérica)", english: "Spanish (Latin America)", keys: [
        "|1234567890'¿qwertyuiop\u{301}+asdfghjklñ{}<zxcvbnm,.-",
        "°!\"#$%&/()=?¡QWERTYUIOP\u{308}*ASDFGHJKLÑ[]>ZXCVBNM;:_",
        "¬|@·~½¬{[]}\\\u{327}@ſ€¶ŧ←↓→øþ\u{308}~æßðđŋħ ĸł~\u{302}\u{300}\\«»¢„“”µ•·",
    ] },
    Table { id: "it", sign: "IT", label: "Italiano", english: "Italian", keys: [
        "\\1234567890'ìqwertyuiopè+asdfghjklòàù<zxcvbnm,.-",
        "|!\"£$%&/()=?^QWERTYUIOPé*ASDFGHJKLç°§>ZXCVBNM;:_",
        "¬¹²³¼½¬{[]}`~@ſ€¶ŧ←↓→øþ[]æßðđŋħ ĸł@#\u{300}««»¢“”ñµ\u{301}·\u{304}",
    ] },
    Table { id: "pt", sign: "PT", label: "Português (Portugal)", english: "Portuguese (Portugal)", keys: [
        "\\1234567890'«qwertyuiop+\u{301}asdfghjklçº\u{303}<zxcvbnm,.-",
        "|!\"#$%&/()=?»QWERTYUIOP*\u{300}ASDFGHJKLÇª\u{302}>ZXCVBNM;:_",
        "¬¹@£§½¬{[]}\\\u{327}@ſ€¶ŧ←↓→øþ\u{308}\u{303}æßðđŋħ ĸł\u{301}\u{302}\u{300}\\«»¢„“”µ•·",
    ] },
    Table { id: "br", sign: "BR", label: "Português (Brasil)", english: "Portuguese (Brazil)", keys: [
        "'1234567890-=qwertyuiop\u{301}[asdfghjklç\u{303}]\\zxcvbnm,.;/",
        "\"!@#$%\u{308}&*()_+QWERTYUIOP\u{300}{ASDFGHJKLÇ\u{302}}|ZXCVBNM<>:?",
        "¬¹²³£¢¬{[]}\\§/?°®ŧ←↓→øþ´ªæßðđŋħ ĸł\u{301}~º\u{30C}«»©„“”µ•· °",
    ] },
    Table { id: "ch", sign: "CH", label: "Deutsch (Schweiz)", english: "German (Switzerland)", keys: [
        "§1234567890'\u{302}qwertzuiopü\u{308}asdfghjklöä$<yxcvbnm,.-",
        "°+\"*ç%&/()=?\u{300}QWERTZUIOPè!ASDFGHJKLéà£>YXCVBNM;:_",
        "¬|@#¼½¬|¢]}\u{301}\u{303}@ſ€¶ŧ←↓→œþ[]æßðđŋħ ĸł\u{301}{}\\«»¢„“”µ•·",
    ] },
    Table { id: "ch-fr", sign: "CHF", label: "Français (Suisse)", english: "French (Switzerland)", keys: [
        "§1234567890'\u{302}qwertzuiopè\u{308}asdfghjkléà$<yxcvbnm,.-",
        "°+\"*ç%&/()=?\u{300}QWERTZUIOPü!ASDFGHJKLöä£>YXCVBNM;:_",
        "¬|@#¼½¬|¢]}\u{301}\u{303}@ſ€¶ŧ←↓→œþ[]æßðđŋħ ĸł\u{301}{}\\«»¢„“”µ•·",
    ] },
    Table { id: "be", sign: "BE", label: "Belgique / België", english: "Belgian", keys: [
        "²&é\"'(§è!çà)-azertyuiop\u{302}$qsdfghjklmùµ<wxcvbn,;:=",
        "³1234567890°_AZERTYUIOP\u{308}*QSDFGHJKLM%£>WXCVBN?./+",
        "¬|@#¼½^{[{}\\\u{327}@ſ€¶ŧ←↓→œþ[]æßðđŋħ ĸł\u{301}\u{301}\u{300}\\«»¢„“”\u{327}•·\u{303}",
    ] },
    Table { id: "ca", sign: "CA", label: "Français (Canada)", english: "French (Canada)", keys: [
        "#1234567890-=qwertyuiop\u{302}\u{327}asdfghjkl;\u{300}<«zxcvbnm,.é",
        "|!\"/$%?&*()_+QWERTYUIOP\u{302}\u{308}ASDFGHJKL:\u{300}>»ZXCVBNM'.É",
        "\\±@£¢¤¬¦²³¼½¾  €  ¥  §¶[]         ~{}°      µ¯ \u{301}",
    ] },
    Table { id: "se", sign: "SE", label: "Svenska / Suomi", english: "Swedish, Finnish", keys: [
        "§1234567890+\u{301}qwertyuiopå\u{308}asdfghjklöä'<zxcvbnm,.-",
        "½!\"#¤%&/()=?\u{300}QWERTYUIOPÅ\u{302}ASDFGHJKLÖÄ*>ZXCVBNM;:_",
        "¶¡@£$€¥{[]}\\±ωσ€®þ←↓→œπ\u{308}\u{303}ªßðđŋħ ĸłøæ´|«»©„“”µ\u{327}·",
    ] },
    Table { id: "no", sign: "NO", label: "Norsk", english: "Norwegian", keys: [
        "|1234567890+\\qwertyuiopå\u{308}asdfghjkløæ'<zxcvbnm,.-",
        "§!\"#¤%&/()=?\u{300}QWERTYUIOPÅ\u{302}ASDFGHJKLØÆ*>ZXCVBNM;:_",
        "¦¡@£$½¥{[]}±\u{301}@ſ€®þ←↓→œπ\u{308}\u{303}ªßðđŋħ ĸł\u{301}\u{302}\u{30B}½«»©„“”µ\u{327}…–",
    ] },
    Table { id: "dk", sign: "DK", label: "Dansk", english: "Danish", keys: [
        "½1234567890+\u{301}qwertyuiopå\u{308}asdfghjklæø'<zxcvbnm,.-",
        "§!\"#¤%&/()=?\u{300}QWERTYUIOPÅ\u{302}ASDFGHJKLÆØ*>ZXCVBNM;:_",
        "¾¡@£$½¥{[]}±|@ſ€®þ←↓→œþ\u{308}\u{303}ªßðđŋħ ĸł\u{301}\u{302}\u{30B}\\«»©„“”µ\u{327}·",
    ] },
    Table { id: "pl", sign: "PL", label: "Polski", english: "Polish", keys: [
        "`1234567890-=qwertyuiop[]asdfghjkl;'\\<zxcvbnm,./",
        "~!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"|>ZXCVBNM<>?",
        "¬≠²³¢€½§·«»–\u{327}πœę©ß←↓→óþ\u{308}\u{303}ąśðæŋ’ə…ł\u{301}\u{302}\u{300}|żźć„”ńµ≤≥",
    ] },
    Table { id: "cz", sign: "CZ", label: "Čeština", english: "Czech", keys: [
        ";+ěščřžýáíé=\u{301}qwertzuiopú)asdfghjklů§\u{308}\\yxcvbnm,.-",
        "\u{30A}1234567890%\u{30C}QWERTZUIOP/(ASDFGHJKL\"!'|YXCVBNM?:_",
        "`!@#$%^&*{}\\\u{304}\\|€¶ŧ←↓→øþ[]~đĐ[]`'łŁ$'\\/°#&@{}^<>*",
    ] },
    Table { id: "hu", sign: "HU", label: "Magyar", english: "Hungarian", keys: [
        "0123456789öüóqwertzuiopőúasdfghjkléáűíyxcvbnm,.-",
        "§'\"+!%/=()ÖÜÓQWERTZUIOPŐÚASDFGHJKLÉÁŰÍYXCVBNM?:_",
        "¬~\u{30C}^\u{306}\u{30A}\u{328}`\u{307}\u{301}\u{30B}\u{308}\u{327}\\|Ä¶ŧ–€Í„”÷×äđĐ[]ħíłŁ$ß¤<>#&@{}<;>*",
    ] },
    Table { id: "tr", sign: "TR", label: "Türkçe", english: "Turkish", keys: [
        "\"1234567890*-qwertyuıopğüasdfghjklşi,<zxcvbnmöç.",
        "é!'^+%&/()=?_QWERTYUIOPĞÜASDFGHJKLŞİ;>ZXCVBNMÖÇ:",
        "<>£#$½¾{[]}\\|@ €¶₺←ûîô \u{308}~âß ª     ´'`|«»¢„“”µ×·\u{307}",
    ] },
    Table { id: "gr", sign: "GR", label: "Ελληνικά", english: "Greek", keys: [
        "`1234567890-=;ςερτυθιοπ[]ασδφγηξκλ\u{301}'\\«ζχψωβνμ,./",
        "~!@#$%^&*()_+:ΣΕΡΤΥΘΙΟΠ{}ΑΣΔΦΓΗΞΚΛ\u{308}\"|»ΖΧΨΩΒΝΜ<>?",
        "―•½£¼€  ₯ °± · €®      \u{303}  §↓      \u{301}\u{300} | →©    «»",
    ] },
    Table { id: "ru", sign: "RU", label: "Русский", english: "Russian", keys: [
        "ё1234567890-=йцукенгшщзхъфывапролджэ\\/ячсмитьбю.",
        "Ё!\"№;%:?*()_+ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭ/|ЯЧСМИТЬБЮ,",
        "        ₽                            |",
    ] },
    Table { id: "ua", sign: "UA", label: "Українська", english: "Ukrainian", keys: [
        "'1234567890-=йцукенгшщзхїфівапролджєґ/ячсмитьбю.",
        "ʼ!\"№;%:?*()_+ЙЦУКЕНГШЩЗХЇФІВАПРОЛДЖЄҐ|ЯЧСМИТЬБЮ,",
        "\u{301}¹²§$°<>•[]—≠јџў®ёњ     ъ ы     љђ э\\| ћ©  ™ «»/",
    ] },
    Table { id: "ar", sign: "AR", label: "العربية", english: "Arabic", keys: [
        "\u{630}1234567890-=\u{636}\u{635}\u{62B}\u{642}\u{641}\u{63A}\u{639}\u{647}\u{62E}\u{62D}\u{62C}\u{62F}\u{634}\u{633}\u{64A}\u{628}\u{644}\u{627}\u{62A}\u{646}\u{645}\u{643}\u{637}\\|\u{626}\u{621}\u{624}\u{631}\u{FEFB}\u{649}\u{629}\u{648}\u{632}\u{638}",
        "\u{651}!@#$%^&*)(_+\u{64E}\u{64B}\u{64F}\u{64C}\u{FEF9}\u{625}`÷×\u{61B}<>\u{650}\u{64D}][\u{FEF7}\u{623}\u{640}\u{60C}/:\"|…~\u{652}}{\u{FEF5}\u{622}',.\u{61F}",
        "\u{66A}\u{661}\u{662}\u{663}\u{664}\u{665}\u{666}\u{667}\u{668}\u{669}\u{660}–≠    \u{6A4}     \u{686}    \u{67E} \u{671} \u{66B} \u{6AF}  ¦»«   \u{670} \u{66C}\u{698}\u{66D}",
    ] },
    Table { id: "he", sign: "HE", label: "עברית", english: "Hebrew", keys: [
        ";1234567890-=/'\u{5E7}\u{5E8}\u{5D0}\u{5D8}\u{5D5}\u{5DF}\u{5DD}\u{5E4}][\u{5E9}\u{5D3}\u{5D2}\u{5DB}\u{5E2}\u{5D9}\u{5D7}\u{5DC}\u{5DA}\u{5E3},\\<\u{5D6}\u{5E1}\u{5D1}\u{5D4}\u{5E0}\u{5DE}\u{5E6}\u{5EA}\u{5E5}.",
        "~!@#$%^&*)(_+QWERTYUIOP}{ASDFGHJKL:\"|>ZXCVBNM><?",
        "\u{5F3}  €₪°\u{5AB}\u{5BD}×  \u{5BE}–\u{5C2}\u{5C1}\u{5B8}\u{5B3} \u{5F0}\u{5B9}  \u{5B7}\u{5B2}\u{5BF}\u{5B0}\u{5BC}  \u{5F1}\u{5F2}\u{5B4} ”„\u{5F4}\u{5BB}| \u{5B6}\u{5B1}   \u{5B5}’‚÷",
    ] },
];

/// What a dead key makes of a letter: the mark, the letters, and what they become.
pub(crate) const COMPOSE: &[(char, &str, &str)] = &[
    ('\u{300}', "AEIOUWYaeiouwy", "ÀÈÌÒÙẀỲàèìòùẁỳ"),
    ('\u{301}', "ACEILNORSUWYZaceilnorsuwyzΑΕΗΙΟΥΩαεηιουω", "ÁĆÉÍĹŃÓŔŚÚẂÝŹáćéíĺńóŕśúẃýźΆΈΉΊΌΎΏάέήίόύώ"),
    ('\u{302}', "ACEGHIJOSUWYaceghijosuwy", "ÂĈÊĜĤÎĴÔŜÛŴŶâĉêĝĥîĵôŝûŵŷ"),
    ('\u{303}', "AEINOUYaeinouy", "ÃẼĨÑÕŨỸãẽĩñõũỹ"),
    ('\u{304}', "AEIOUaeiou", "ĀĒĪŌŪāēīōū"),
    ('\u{306}', "AEGIOUaegiou", "ĂĔĞĬŎŬăĕğĭŏŭ"),
    ('\u{307}', "CEGIZcegz", "ĊĖĠİŻċėġż"),
    ('\u{308}', "AEIOUWYaeiouwyΙΥιυ", "ÄËÏÖÜẄŸäëïöüẅÿΪΫϊϋ"),
    ('\u{30A}', "AUau", "ÅŮåů"),
    ('\u{30B}', "OUou", "ŐŰőű"),
    ('\u{30C}', "ACDEGILNORSTUZacdegilnorstuz", "ǍČĎĚǦǏĽŇǑŘŠŤǓŽǎčďěǧǐľňǒřšťǔž"),
    ('\u{327}', "CGKLNRSTcgklnrst", "ÇĢĶĻŅŖŞŢçģķļņŗşţ"),
    ('\u{328}', "AEIUaeiu", "ĄĘĮŲąęįų"),
];
