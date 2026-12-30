//! The other words of the desktop: Settings, Software, the sign-in screen, Task Manager, the print sheet, Player and the like,
//! in each locale's language. [`crate::menus`] has those of the menus and of Files.

use alloc::string::String;

/// English, German, French, Arabic, Hebrew. `{}` stands for what is put in, in the same order in every language.
const WORDS: &[[&str; 5]] = &[
    // Settings: Status, Wi-Fi, Backups.
    ["No status from the system yet.", "Noch kein Status vom System.", "Aucun état du système pour l’instant.", "لا توجد حالة من النظام بعد.", "אין עדיין מצב מהמערכת."],
    ["Everything is working.", "Alles funktioniert.", "Tout fonctionne.", "كل شيء يعمل.", "הכול פועל."],
    ["Something needs a look.", "Etwas sollte angesehen werden.", "Un point est à vérifier.", "هناك ما يحتاج إلى نظرة.", "יש משהו שכדאי לבדוק."],
    ["Something needs attention.", "Etwas braucht Aufmerksamkeit.", "Un point demande votre attention.", "هناك ما يحتاج إلى اهتمام.", "יש משהו שדורש טיפול."],
    ["Nothing to do", "Nichts zu tun", "Rien à faire", "لا شيء مطلوب", "אין מה לעשות"],
    ["Join a network from the signal icon on the bar.", "Mit einem Netzwerk verbinden Sie sich über das Signalsymbol in der Leiste.", "Rejoignez un réseau depuis l’icône de signal de la barre.", "انضم إلى شبكة من أيقونة الإشارة في الشريط.", "אפשר להתחבר לרשת מסמל האות בסרגל."],
    ["Disconnect", "Trennen", "Déconnecter", "قطع الاتصال", "ניתוק"],
    ["Forget selected network", "Netzwerk vergessen", "Oublier le réseau choisi", "نسيان الشبكة المحددة", "שכחת הרשת שנבחרה"],
    ["Remembered networks", "Gemerkte Netzwerke", "Réseaux mémorisés", "الشبكات المحفوظة", "רשתות שנשמרו"],
    ["None yet: a network joined once is remembered.", "Noch keine: Ein einmal verbundenes Netzwerk wird gemerkt.", "Aucun : un réseau rejoint une fois est mémorisé.", "لا يوجد بعد: تُحفظ كل شبكة انضممت إليها مرة.", "אין עדיין: רשת שהתחברת אליה פעם אחת נשמרת."],
    ["No networks in range", "Keine Netzwerke in Reichweite", "Aucun réseau à portée", "لا توجد شبكات في النطاق", "אין רשתות בטווח"],
    ["saved", "gespeichert", "enregistré", "محفوظة", "שמורה"],
    ["Passphrase for {}", "Passphrase für {}", "Phrase secrète pour {}", "عبارة المرور لشبكة {}", "ביטוי הסיסמה של {}"],
    ["Wi-Fi Networks", "WLAN-Netzwerke", "Réseaux Wi-Fi", "شبكات Wi-Fi", "רשתות Wi-Fi"],
    ["Networks", "Netzwerke", "Réseaux", "الشبكات", "רשתות"],
    ["Connected", "Verbunden", "Connecté", "متصل", "מחובר"],
    ["Disconnected", "Getrennt", "Déconnecté", "غير متصل", "מנותק"],
    ["Not connected.", "Nicht verbunden.", "Non connecté.", "غير متصل.", "לא מחובר."],
    ["Disconnected. Remembered networks are not joined again until the next join.", "Getrennt. Gemerkte Netzwerke werden erst nach der nächsten Verbindung wieder genutzt.", "Déconnecté. Les réseaux mémorisés ne seront rejoints qu’après la prochaine connexion.", "تم قطع الاتصال. لن يُنضم إلى الشبكات المحفوظة حتى الاتصال التالي.", "מנותק. לא תהיה התחברות לרשתות שנשמרו עד ההתחברות הבאה."],
    ["Type the passphrase, then press Enter", "Passphrase eingeben, dann Enter drücken", "Saisissez la phrase secrète, puis Entrée", "اكتب عبارة المرور ثم اضغط Enter", "יש להקליד את ביטוי הסיסמה וללחוץ Enter"],
    ["No answer from the backup service.", "Keine Antwort vom Sicherungsdienst.", "Le service de sauvegarde ne répond pas.", "لا رد من خدمة النسخ الاحتياطي.", "אין תשובה משירות הגיבוי."],
    ["Back up now", "Jetzt sichern", "Sauvegarder", "نسخ احتياطي الآن", "גיבוי עכשיו"],
    ["Restore home folder", "Ordner wiederherstellen", "Restaurer mon dossier", "استعادة مجلد المنزل", "שחזור תיקיית הבית"],
    ["Snapshots", "Sicherungen", "Sauvegardes", "النسخ", "גיבויים"],
    ["Snapshot {}, {}", "Sicherung {}, {}", "Sauvegarde {}, {}", "النسخة {}، {}", "גיבוי {}, {}"],
    ["No snapshots to show.", "Keine Sicherungen vorhanden.", "Aucune sauvegarde à afficher.", "لا توجد نسخ لعرضها.", "אין גיבויים להצגה."],
    ["{} files", "{} Dateien", "{} fichiers", "{} ملفات", "{} קבצים"],
    ["damaged", "beschädigt", "endommagée", "تالفة", "פגום"],
    ["Only the admin runs backups.", "Nur ein Administrator startet Sicherungen.", "Seul un administrateur lance les sauvegardes.", "المسؤول وحده يشغّل النسخ الاحتياطي.", "רק מנהל מפעיל גיבויים."],
    ["Backing up…", "Wird gesichert…", "Sauvegarde…", "جارٍ النسخ الاحتياطي…", "מתבצע גיבוי…"],
    ["Restoring…", "Wird wiederhergestellt…", "Restauration…", "جارٍ الاستعادة…", "מתבצע שחזור…"],
    ["Backing up: {} of {} files so far", "Sicherung: bisher {} von {} Dateien", "Sauvegarde : {} fichiers sur {}", "النسخ الاحتياطي: {} من {} ملفات حتى الآن", "גיבוי: {} מתוך {} קבצים עד כה"],
    ["Restoring: {} of {} files", "Wiederherstellung: {} von {} Dateien", "Restauration : {} fichiers sur {}", "الاستعادة: {} من {} ملفات", "שחזור: {} מתוך {} קבצים"],
    // Settings: Permissions.
    ["built in", "gehört zum System", "intégrée", "مدمج", "מובנה"],
    ["process", "Prozess", "processus", "عملية", "תהליך"],
    ["process x{}", "Prozess ×{}", "processus ×{}", "عملية ×{}", "תהליך ×{}"],
    ["no access asked", "braucht keinen Zugriff", "aucun accès demandé", "لا يطلب وصولًا", "לא ביקש גישה"],
    ["{} of {} allowed", "{} von {} erlaubt", "{} sur {} autorisés", "{} من {} مسموح", "{} מתוך {} מותרות"],
    ["fixed", "fest", "fixe", "ثابت", "קבוע"],
    ["more above", "weiter oben mehr", "suite plus haut", "المزيد أعلاه", "עוד למעלה"],
    ["more below", "weiter unten mehr", "suite plus bas", "المزيد أدناه", "עוד למטה"],
    ["Nothing to show.", "Nichts anzuzeigen.", "Rien à afficher.", "لا شيء لعرضه.", "אין מה להציג."],
    ["{}  ·  version {}", "{}  ·  Version {}", "{}  ·  version {}", "{}  ·  الإصدار {}", "{}  ·  גרסה {}"],
    ["version {}", "Version {}", "version {}", "الإصدار {}", "גרסה {}"],
    ["Version {}", "Version {}", "Version {}", "الإصدار {}", "גרסה {}"],
    ["Running now: {}", "Läuft gerade: {}", "En cours : {}", "قيد التشغيل الآن: {}", "פועל עכשיו: {}"],
    ["Not running", "Läuft nicht", "Inactif", "لا يعمل", "אינו פועל"],
    ["Built-in apps ship sealed in /System/Applications. System Integrity keeps even the administrator from changing them, and they use fixed rights set by the system, so there is nothing to switch here.",
     "Die Apps des Systems liegen versiegelt in /System/Applications. Die Systemintegrität verhindert, dass selbst Administratoren sie ändern. Ihre Rechte legt das System fest, deshalb gibt es hier nichts umzuschalten.",
     "Les apps du système sont scellées dans /System/Applications. L’intégrité du système empêche même un administrateur de les modifier. Leurs droits sont fixés par le système : il n’y a rien à régler ici.",
     "تأتي تطبيقات النظام مختومة في /System/Applications. تمنع سلامة النظام حتى المسؤول من تغييرها، وصلاحياتها يحددها النظام، فلا شيء هنا لتبديله.",
     "היישומים המובנים חתומים בתיקייה /System/Applications. שלמות המערכת מונעת אפילו ממנהל לשנות אותם, והזכויות שלהם נקבעות על ידי המערכת, ולכן אין כאן מה לשנות."],
    ["System services and running programs use fixed rights set by the system and the signed program. To stop one, use the Task Manager.",
     "Systemdienste und laufende Programme haben feste Rechte, die das System und das signierte Programm bestimmen. Beenden lassen sie sich im Task-Manager.",
     "Les services du système et les programmes en cours ont des droits fixes, définis par le système et le programme signé. Pour en arrêter un, utilisez le gestionnaire des tâches.",
     "تستخدم خدمات النظام والبرامج العاملة صلاحيات ثابتة يحددها النظام والبرنامج الموقّع. لإيقاف أحدها استخدم مدير المهام.",
     "לשירותי המערכת ולתוכניות הפועלות יש זכויות קבועות שנקבעות על ידי המערכת והתוכנית החתומה. כדי לעצור אחת מהן יש להשתמש במנהל המשימות."],
    ["This app asks for no access beyond its own folders.", "Diese App braucht nur ihre eigenen Ordner.", "Cette app ne demande que ses propres dossiers.", "لا يطلب هذا التطبيق وصولًا خارج مجلداته.", "היישום אינו מבקש גישה מעבר לתיקיות שלו."],
    ["Allow this app to", "Diese App darf", "Autoriser cette app à", "السماح لهذا التطبيق بما يلي", "לאפשר ליישום"],
    ["Everyone", "Alle", "Tous", "الجميع", "כולם"],
    ["You", "Sie", "Vous", "أنت", "את/ה"],
    ["{} for everyone", "{} für alle", "{} pour tous", "{} للجميع", "{} לכולם"],
    ["Blocked", "Gesperrt", "Bloqué", "محظور", "חסום"],
    ["Allowed", "Erlaubt", "Autorisé", "مسموح", "מותר"],
    ["Ask", "Fragen", "Demander", "سؤال", "לשאול"],
    ["Blocked by admin", "Vom Admin gesperrt", "Bloqué par l’admin", "حظره المسؤول", "נחסם על ידי מנהל"],
    ["Allowed by admin", "Vom Admin erlaubt", "Autorisé par l’admin", "سمح به المسؤول", "הותר על ידי מנהל"],
    ["blocked by the administrator", "vom Administrator gesperrt", "bloqué par l’administrateur", "حظره المسؤول", "נחסם על ידי המנהל"],
    ["allowed by the administrator", "vom Administrator erlaubt", "autorisé par l’administrateur", "سمح به المسؤول", "הותר על ידי המנהל"],
    ["Apps", "Apps", "Apps", "التطبيقات", "יישומים"],
    ["Files: read", "Dateien: lesen", "Fichiers : lire", "الملفات: قراءة", "קבצים: קריאה"],
    ["Files: write", "Dateien: schreiben", "Fichiers : écrire", "الملفات: كتابة", "קבצים: כתיבה"],
    ["Files: share", "Dateien: teilen", "Fichiers : partager", "الملفات: مشاركة", "קבצים: שיתוף"],
    ["System information", "Systeminformationen", "Informations système", "معلومات النظام", "מידע על המערכת"],
    ["Programs", "Programme", "Programmes", "البرامج", "תוכניות"],
    ["Network", "Netzwerk", "Réseau", "الشبكة", "רשת"],
    ["Other", "Anderes", "Autre", "أخرى", "אחר"],
    ["read your files", "Ihre Dateien lesen", "lire vos fichiers", "قراءة ملفاتك", "לקרוא את הקבצים שלך"],
    ["create and change your files", "Ihre Dateien anlegen und ändern", "créer et modifier vos fichiers", "إنشاء ملفاتك وتغييرها", "ליצור ולשנות את הקבצים שלך"],
    ["share files with other people", "Dateien mit anderen teilen", "partager des fichiers avec d’autres personnes", "مشاركة الملفات مع آخرين", "לשתף קבצים עם אנשים אחרים"],
    ["search your files", "Ihre Dateien durchsuchen", "chercher dans vos fichiers", "البحث في ملفاتك", "לחפש בקבצים שלך"],
    ["see system and hardware details", "System- und Gerätedaten sehen", "voir les détails du système et du matériel", "الاطلاع على تفاصيل النظام والعتاد", "לראות פרטים על המערכת והחומרה"],
    ["start and stop programs", "Programme starten und beenden", "lancer et arrêter des programmes", "تشغيل البرامج وإيقافها", "להפעיל ולעצור תוכניות"],
    ["use the network", "das Netzwerk benutzen", "utiliser le réseau", "استخدام الشبكة", "להשתמש ברשת"],
    ["open windows and change the appearance", "Fenster öffnen und das Aussehen ändern", "ouvrir des fenêtres et changer l’apparence", "فتح النوافذ وتغيير المظهر", "לפתוח חלונות ולשנות את המראה"],
    ["do something else", "etwas anderes tun", "faire autre chose", "القيام بشيء آخر", "לעשות משהו אחר"],
    // Asking for a permission.
    ["Don't allow", "Nicht erlauben", "Refuser", "عدم السماح", "לא לאפשר"],
    ["Allow this time", "Dieses Mal", "Cette fois", "هذه المرة", "הפעם בלבד"],
    ["Always allow", "Immer erlauben", "Toujours", "السماح دائمًا", "תמיד לאפשר"],
    ["Allow", "Erlauben", "Autoriser", "السماح", "לאפשר"],
    ["Allow {} to {}?", "{} erlauben: {}?", "Autoriser {} à {} ?", "السماح لـ {} بما يلي: {}؟", "לאפשר ליישום {} {}?"],
    ["{} is an installed app asking for this permission ({}). Always allow remembers your choice for your account; you can change it later in Settings, Permissions.",
     "{} ist eine installierte App und fragt nach diesem Recht ({}). „Immer erlauben“ merkt sich Ihre Wahl für Ihr Konto. Später ändern Sie sie unter Einstellungen, Berechtigungen.",
     "{} est une app installée qui demande cette autorisation ({}). « Toujours » retient votre choix pour votre compte ; vous pourrez le changer dans Réglages, Autorisations.",
     "{} تطبيق مثبّت يطلب هذا الإذن ({}). يحفظ «السماح دائمًا» اختيارك لحسابك، ويمكنك تغييره لاحقًا في الإعدادات، الأذونات.",
     "{} הוא יישום מותקן שמבקש את ההרשאה הזאת ({}). ״תמיד לאפשר״ זוכר את הבחירה לחשבון שלך. אפשר לשנות אותה אחר כך בהגדרות, הרשאות."],
    ["Allow {} to use admin rights?", "{} Administratorrechte geben?", "Donner à {} les droits d’administrateur ?", "منح {} صلاحيات المسؤول؟", "לתת ל־{} זכויות מנהל?"],
    ["It gave no reason.", "Ein Grund wurde nicht genannt.", "Aucune raison n’est donnée.", "لم يذكر سببًا.", "לא צוינה סיבה."],
    ["It says: \"{}\"", "Es sagt: „{}“", "Il indique : « {} »", "يقول: «{}»", "הסיבה שנמסרה: ״{}״"],
    ["Process {} run by {}. It keeps the rights until it gives them up or ends. Enter the admin's PIN or password to allow it.",
     "Prozess {}, gestartet von {}. Er behält die Rechte, bis er sie abgibt oder endet. Zum Erlauben PIN oder Passwort eines Administrators eingeben.",
     "Processus {}, lancé par {}. Il garde ces droits jusqu’à ce qu’il les rende ou se termine. Saisissez le code ou le mot de passe de l’administrateur pour l’autoriser.",
     "العملية {} شغّلها {}. تحتفظ بالصلاحيات حتى تتخلى عنها أو تنتهي. أدخل رمز المسؤول أو كلمة مروره للسماح.",
     "תהליך {} שהופעל על ידי {}. הזכויות יישארו לו עד שיוותר עליהן או יסתיים. כדי לאפשר יש להזין את הקוד או הסיסמה של המנהל."],
    ["Admin PIN or password", "PIN oder Passwort des Administrators", "Code ou mot de passe administrateur", "رمز المسؤول أو كلمة مروره", "קוד או סיסמה של מנהל"],
    ["{} asks for {}", "{} fragt nach: {}", "{} demande : {}", "يطلب {}: {}", "{} מבקש: {}"],
    ["{} needs administrator rights", "{} braucht Administratorrechte", "{} a besoin des droits d’administrateur", "يحتاج {} إلى صلاحيات المسؤول", "{} צריך זכויות מנהל"],
    // Settings: Appearance.
    ["MODE", "MODUS", "MODE", "الوضع", "מצב"],
    ["WALLPAPER", "HINTERGRUNDBILD", "FOND D’ÉCRAN", "الخلفية", "טפט"],
    ["ACCENT", "AKZENTFARBE", "COULEUR D’ACCENT", "لون التمييز", "צבע הדגשה"],
    ["Mode", "Modus", "Mode", "الوضع", "מצב"],
    ["Wallpaper", "Hintergrundbild", "Fond d’écran", "الخلفية", "טפט"],
    ["Accent", "Akzentfarbe", "Couleur d’accent", "لون التمييز", "צבע הדגשה"],
    ["Light", "Hell", "Clair", "فاتح", "בהיר"],
    ["Dark", "Dunkel", "Sombre", "داكن", "כהה"],
    ["Your picture", "Eigenes Bild", "Votre image", "صورتك", "תמונה שלך"],
    ["Choose\u{2026}", "Auswählen\u{2026}", "Choisir\u{2026}", "اختيار\u{2026}", "בחירה\u{2026}"],
    ["Show again", "Wieder zeigen", "Réafficher", "عرض مجددًا", "להציג שוב"],
    ["Auto (from wallpaper)", "Automatisch (vom Hintergrundbild)", "Auto (selon le fond d’écran)", "تلقائي (من الخلفية)", "אוטומטי (לפי הטפט)"],
    ["Auto", "Automatisch", "Auto", "تلقائي", "אוטומטי"],
    ["Preview", "Vorschau", "Aperçu", "معاينة", "תצוגה מקדימה"],
    ["Selected", "Ausgewählt", "Choisi", "محدد", "נבחר"],
    ["Size of text and windows", "Größe von Text und Fenstern", "Taille du texte et des fenêtres", "حجم النصوص والنوافذ", "גודל הטקסט והחלונות"],
    ["Open my windows again when I sign in", "Meine Fenster beim Anmelden wieder öffnen", "Rouvrir mes fenêtres à la connexion", "إعادة فتح نوافذي عند تسجيل الدخول", "לפתוח שוב את החלונות שלי בכניסה"],
    ["Up and Down choose a row; Left, Right, Space or Enter change it; Tab moves between pages.", "Auf und Ab wählen eine Zeile, Links, Rechts, Leertaste oder Enter ändern sie, Tab wechselt die Seite.", "Haut et Bas choisissent une ligne ; Gauche, Droite, Espace ou Entrée la changent ; Tab change de page.", "السهمان لأعلى ولأسفل يختاران صفًا، واليسار واليمين والمسافة وEnter تغيّره، وTab ينقل بين الصفحات.", "החצים למעלה ולמטה בוחרים שורה; שמאלה, ימינה, רווח או Enter משנים אותה; Tab עובר בין הדפים."],
    ["Choose a picture", "Bild auswählen", "Choisissez une image", "اختر صورة", "בחירת תמונה"],
    ["Right-click it and choose Use as Wallpaper.", "Mit der rechten Maustaste anklicken und „Als Hintergrundbild verwenden“ wählen.", "Faites un clic droit dessus et choisissez Utiliser comme fond d’écran.", "انقر عليها بالزر الأيمن واختر استخدام كخلفية للشاشة.", "יש ללחוץ עליה בלחצן הימני ולבחור שימוש כטפט."],
    // Settings: Region.
    ["Nobody on the network is told the name.", "Niemand im Netzwerk erfährt den Namen.", "Personne sur le réseau ne connaît le nom.", "لا يُعلن الاسم لأحد على الشبكة.", "איש ברשת אינו מקבל את השם."],
    ["Others find it once the network is up and the name is free.", "Andere finden ihn, sobald das Netzwerk da und der Name frei ist.", "Les autres le trouvent dès que le réseau est actif et le nom libre.", "يجده الآخرون عندما تعمل الشبكة ويكون الاسم متاحًا.", "אחרים ימצאו אותו כשהרשת תפעל והשם יהיה פנוי."],
    ["Others find it as {}.", "Andere finden ihn als {}.", "Les autres le trouvent sous le nom {}.", "يجده الآخرون باسم {}.", "אחרים מוצאים אותו בשם {}."],
    ["Set {}.", "Gestellt {}.", "Réglée {}.", "ضُبطت {}.", "כוון {}."],
    ["{} is asked for the time.", "Die Uhrzeit kommt von {}.", "L’heure est demandée à {}.", "يُسأل {} عن الوقت.", "השעה נשאלת מ־{}."],
    ["The computer's own clock is not checked.", "Die Uhr des Computers wird nicht abgeglichen.", "L’horloge de l’ordinateur n’est pas vérifiée.", "لا يجري التحقق من ساعة الحاسوب.", "השעון של המחשב אינו נבדק."],
    ["{} all year", "{} das ganze Jahr", "{} toute l’année", "{} طوال السنة", "{} כל השנה"],
    ["Letters, digits and dashes. The Terminal shows it.", "Buchstaben, Ziffern und Bindestriche. Das Terminal zeigt ihn.", "Lettres, chiffres et tirets. Le Terminal l’affiche.", "حروف وأرقام وشرطات. تعرضه الطرفية.", "אותיות, ספרות ומקפים. המסוף מציג אותו."],
    ["An administrator can change the name, the clock and the time zone.", "Name, Uhr und Zeitzone kann ein Administrator ändern.", "Un administrateur peut changer le nom, l’heure et le fuseau.", "يستطيع مسؤول تغيير الاسم والساعة والمنطقة الزمنية.", "מנהל יכול לשנות את השם, את השעון ואת אזור הזמן."],
    ["Set", "Stellen", "Régler", "ضبط", "כוונון"],
    ["Search for a city, or UTC+2", "Stadt suchen, oder UTC+2", "Cherchez une ville, ou UTC+2", "ابحث عن مدينة، أو UTC+2", "חיפוש עיר, או UTC+2"],
    ["No time zone has that in its name.", "Keine Zeitzone hat das im Namen.", "Aucun fuseau ne contient cela dans son nom.", "لا توجد منطقة زمنية بهذا الاسم.", "אין אזור זמן עם זה בשמו."],
    ["Search for a keyboard", "Tastatur suchen", "Cherchez un clavier", "ابحث عن لوحة مفاتيح", "חיפוש מקלדת"],
    ["No keyboard has that in its name.", "Keine Tastatur hat das im Namen.", "Aucun clavier ne contient cela dans son nom.", "لا توجد لوحة مفاتيح بهذا الاسم.", "אין מקלדת עם זה בשמה."],
    ["Choose up to four.", "Bis zu vier wählen.", "Choisissez-en jusqu’à quatre.", "اختر حتى أربع لوحات.", "אפשר לבחור עד ארבע."],
    ["Choose up to four; {} goes to the next.", "Bis zu vier; {} wechselt zur nächsten.", "Jusqu’à quatre ; {} passe au suivant.", "اختر حتى أربع؛ {} للانتقال إلى التالية.", "אפשר לבחור עד ארבע; {} עובר לבאה."],
    ["Up to four keyboards, and one of them with the letters a to z.", "Bis zu vier Tastaturen, eine davon mit den Buchstaben a bis z.", "Jusqu’à quatre claviers, dont un avec les lettres a à z.", "حتى أربع لوحات مفاتيح، إحداها بالحروف من a إلى z.", "עד ארבע מקלדות, ואחת מהן עם האותיות a עד z."],
    ["Caps Lock is on.", "Die Feststelltaste ist an.", "Verrouillage des majuscules activé.", "مفتاح Caps Lock مفعّل.", "Caps Lock פועל."],
    ["The time zone is {} now.", "Die Zeitzone ist jetzt {}.", "Le fuseau horaire est maintenant {}.", "المنطقة الزمنية الآن {}.", "אזור הזמן הוא עכשיו {}."],
    ["The computer is called {} now.", "Der Computer heißt jetzt {}.", "L’ordinateur s’appelle maintenant {}.", "اسم الحاسوب الآن {}.", "שם המחשב הוא עכשיו {}."],
    ["The settings service did not take the change. Try again.", "Der Einstellungsdienst hat die Änderung nicht angenommen. Bitte erneut versuchen.", "Le service des réglages n’a pas pris le changement. Réessayez.", "لم تقبل خدمة الإعدادات التغيير. حاول مرة أخرى.", "שירות ההגדרות לא קיבל את השינוי. יש לנסות שוב."],
    ["The clock is set to {}.", "Die Uhr ist auf {} gestellt.", "L’horloge est réglée sur {}.", "ضُبطت الساعة على {}.", "השעון כוון ל־{}."],
    // Settings: Printers, and the print sheet.
    ["Nearby", "In der Nähe", "À proximité", "قريبة", "בקרבת מקום"],
    ["Not trusted yet: nothing is printed on it", "Noch nicht bestätigt: Es wird nicht darauf gedruckt", "Pas encore approuvée : rien n’y est imprimé", "غير موثوقة بعد: لا يُطبع عليها شيء", "עוד לא אושרה: דבר אינו מודפס בה"],
    ["It shows another certificate than the trusted one", "Er zeigt ein anderes Zertifikat als das bestätigte", "Elle présente un autre certificat que celui approuvé", "تعرض شهادة غير الشهادة الموثوقة", "היא מציגה אישור אחר מזה שאושר"],
    ["Not asked yet", "Noch nicht gefragt", "Pas encore interrogée", "لم تُسأل بعد", "עוד לא נשאלה"],
    ["It has not said what it can do.", "Er hat nicht gesagt, was er kann.", "Elle n’a pas indiqué ce qu’elle sait faire.", "لم تذكر ما تستطيع فعله.", "היא לא מסרה מה היא יודעת לעשות."],
    ["It prints documents as they are.", "Er druckt Dokumente, wie sie sind.", "Elle imprime les documents tels quels.", "تطبع المستندات كما هي.", "היא מדפיסה מסמכים כמות שהם."],
    ["It is on USB.", "Er hängt am USB-Anschluss.", "Elle est branchée en USB.", "موصولة عبر USB.", "היא מחוברת ב־USB."],
    ["Documents go to it unencrypted.", "Dokumente gehen unverschlüsselt an ihn.", "Les documents lui sont envoyés sans chiffrement.", "تُرسل إليها المستندات دون تشفير.", "המסמכים נשלחים אליה ללא הצפנה."],
    ["Documents go to it encrypted; its certificate is trusted.", "Dokumente gehen verschlüsselt an ihn, sein Zertifikat ist bestätigt.", "Les documents lui sont envoyés chiffrés ; son certificat est approuvé.", "تُرسل إليها المستندات مشفّرة، وشهادتها موثوقة.", "המסמכים נשלחים אליה מוצפנים; האישור שלה מהימן."],
    ["It is encrypted, and has not shown its certificate yet.", "Er verschlüsselt, hat sein Zertifikat aber noch nicht gezeigt.", "Elle est chiffrée et n’a pas encore présenté son certificat.", "تستخدم التشفير ولم تعرض شهادتها بعد.", "היא מוצפנת, ועוד לא הציגה את האישור שלה."],
    ["Compare its certificate with the printer's own:", "Zertifikat mit dem am Drucker vergleichen:", "Comparez son certificat avec celui de l’imprimante :", "قارن شهادتها بشهادة الطابعة نفسها:", "יש להשוות את האישור לזה שבמדפסת עצמה:"],
    ["It was replaced, or something else answers for it:", "Er wurde ersetzt, oder etwas anderes antwortet an seiner Stelle:", "Elle a été remplacée, ou autre chose répond à sa place :", "استُبدلت، أو أن شيئًا آخر يرد بدلًا منها:", "היא הוחלפה, או שמשהו אחר עונה במקומה:"],
    ["Make default", "Als Standard", "Par défaut", "جعلها افتراضية", "ברירת מחדל"],
    ["Trust it", "Bestätigen", "Approuver", "الوثوق بها", "לאשר"],
    ["Ask again", "Neu fragen", "Redemander", "سؤالها مجددًا", "לשאול שוב"],
    ["Remove", "Entfernen", "Supprimer", "إزالة", "הסרה"],
    ["None yet. Add one that was found, or type its address.", "Noch keine. Einen gefundenen hinzufügen oder die Adresse eingeben.", "Aucune. Ajoutez-en une trouvée ou saisissez son adresse.", "لا توجد بعد. أضف طابعة عُثر عليها أو اكتب عنوانها.", "אין עדיין. אפשר להוסיף אחת שנמצאה או להקליד כתובת."],
    ["None yet. An administrator adds them here.", "Noch keine. Ein Administrator fügt sie hier hinzu.", "Aucune. Un administrateur les ajoute ici.", "لا توجد بعد. يضيفها مسؤول هنا.", "אין עדיין. מנהל מוסיף אותן כאן."],
    ["Looking\u{2026}", "Suche\u{2026}", "Recherche\u{2026}", "جارٍ البحث\u{2026}", "מתבצע חיפוש\u{2026}"],
    ["Looking for printers\u{2026}", "Drucker werden gesucht\u{2026}", "Recherche d’imprimantes\u{2026}", "جارٍ البحث عن طابعات\u{2026}", "מתבצע חיפוש מדפסות\u{2026}"],
    ["No printers were found.", "Es wurden keine Drucker gefunden.", "Aucune imprimante trouvée.", "لم يُعثر على طابعات.", "לא נמצאו מדפסות."],
    ["Find looks for those on the network.", "„Suchen“ findet die im Netzwerk.", "Rechercher trouve celles du réseau.", "يبحث زر البحث عن الطابعات على الشبكة.", "החיפוש מוצא מדפסות ברשת."],
    ["added", "hinzugefügt", "ajoutée", "مضافة", "נוספה"],
    ["Add", "Hinzufügen", "Ajouter", "إضافة", "הוספה"],
    ["Or by its address:", "Oder mit der Adresse:", "Ou par son adresse :", "أو بعنوانها:", "או לפי כתובת:"],
    ["An administrator adds and removes printers.", "Ein Administrator fügt Drucker hinzu und entfernt sie.", "Un administrateur ajoute et supprime les imprimantes.", "يضيف المسؤول الطابعات ويزيلها.", "מנהל מוסיף ומסיר מדפסות."],
    ["Address of a printer", "Adresse eines Druckers", "Adresse d’une imprimante", "عنوان طابعة", "כתובת של מדפסת"],
    ["{} was added. Compare its certificate before it is used.", "{} wurde hinzugefügt. Vor dem Benutzen das Zertifikat vergleichen.", "{} a été ajoutée. Comparez son certificat avant de l’utiliser.", "أُضيفت {}. قارن شهادتها قبل استخدامها.", "{} נוספה. יש להשוות את האישור שלה לפני השימוש."],
    ["{} was added.", "{} wurde hinzugefügt.", "{} a été ajoutée.", "أُضيفت {}.", "{} נוספה."],
    ["That is no address of a printer: ipp:// or ipps://, its name, and where it is there.", "Das ist keine Druckeradresse: ipp:// oder ipps://, der Name und der Pfad dort.", "Ce n’est pas l’adresse d’une imprimante : ipp:// ou ipps://, son nom, puis le chemin.", "ليس هذا عنوان طابعة: ipp:// أو ipps:// ثم الاسم ثم المسار.", "זו אינה כתובת של מדפסת: ipp:// או ipps://, השם, והנתיב שם."],
    ["{} has this address already.", "{} hat diese Adresse schon.", "{} a déjà cette adresse.", "لدى {} هذا العنوان بالفعل.", "ל־{} כבר יש הכתובת הזאת."],
    ["Documents go to {} when no other is chosen.", "Dokumente gehen an {}, wenn kein anderer gewählt ist.", "Les documents vont à {} si aucune autre n’est choisie.", "تذهب المستندات إلى {} إن لم تُختر طابعة أخرى.", "המסמכים נשלחים אל {} אם לא נבחרה מדפסת אחרת."],
    ["Asking {} what it is.", "{} wird gefragt.", "Interrogation de {}.", "جارٍ سؤال {}.", "נשלחת שאלה אל {}."],
    ["{} is trusted by its certificate now.", "{} ist jetzt mit seinem Zertifikat bestätigt.", "{} est maintenant approuvée par son certificat.", "أصبحت {} موثوقة بشهادتها.", "{} מאושרת עכשיו לפי האישור שלה."],
    ["{} was removed.", "{} wurde entfernt.", "{} a été supprimée.", "أُزيلت {}.", "{} הוסרה."],
    ["Copies", "Kopien", "Copies", "النسخ", "עותקים"],
    ["Paper", "Papier", "Papier", "الورق", "נייר"],
    ["Sides", "Seiten", "Faces", "الأوجه", "צדדים"],
    ["Colour", "Farbe", "Couleur", "اللون", "צבע"],
    ["Pages", "Bereich", "Pages", "الصفحات", "עמודים"],
    ["As loaded", "Eingelegtes", "Celui chargé", "المحمّل", "הטעון"],
    ["One side", "Einseitig", "Recto", "وجه واحد", "צד אחד"],
    ["Both sides", "Beidseitig", "Recto verso", "الوجهان", "שני הצדדים"],
    ["Short edge", "Kurze Kante", "Bord court", "الحافة القصيرة", "קצה קצר"],
    ["Greyscale", "Graustufen", "Gris", "تدرج رمادي", "גווני אפור"],
    ["As it prints", "Wie der Drucker", "Par défaut", "كما تطبع", "כמו המדפסת"],
    ["All", "Alle", "Toutes", "الكل", "הכול"],
    ["not answering", "antwortet nicht", "ne répond pas", "لا ترد", "אינה עונה"],
    ["The printer does not answer now.", "Der Drucker antwortet gerade nicht.", "L’imprimante ne répond pas pour l’instant.", "لا ترد الطابعة الآن.", "המדפסת אינה עונה כרגע."],
    ["Asking the printer what it can do\u{2026}", "Der Drucker wird gefragt, was er kann\u{2026}", "L’imprimante est interrogée\u{2026}", "جارٍ سؤال الطابعة عما تستطيع\u{2026}", "המדפסת נשאלת מה היא יודעת לעשות\u{2026}"],
    ["no printers yet", "noch keine Drucker", "aucune imprimante", "لا توجد طابعات بعد", "אין עדיין מדפסות"],
    ["Print {}", "{} drucken", "Imprimer {}", "طباعة {}", "הדפסת {}"],
    ["Print", "Drucken", "Imprimer", "طباعة", "הדפסה"],
    ["No printers yet", "Noch keine Drucker", "Aucune imprimante", "لا توجد طابعات بعد", "אין עדיין מדפסות"],
    ["An administrator adds them in Settings > Printers.", "Ein Administrator fügt sie unter Einstellungen > Drucker hinzu.", "Un administrateur les ajoute dans Réglages > Imprimantes.", "يضيفها مسؤول في الإعدادات > الطابعات.", "מנהל מוסיף אותן בהגדרות > מדפסות."],
    // Software.
    ["A to Z", "A bis Z", "De A à Z", "أبجديًا", "לפי שם"],
    ["Updates first", "Updates zuerst", "Mises à jour", "التحديثات أولًا", "עדכונים תחילה"],
    ["Browse", "Entdecken", "Parcourir", "تصفح", "עיון"],
    ["Installed", "Installiert", "Installé", "مثبت", "מותקן"],
    ["History", "Verlauf", "Historique", "السجل", "היסטוריה"],
    ["Search", "Suchen", "Rechercher", "بحث", "חיפוש"],
    ["Automatic: Off", "Automatisch: aus", "Auto : non", "تلقائي: لا", "אוטומטי: כבוי"],
    ["Automatic: Programs", "Automatisch: Programme", "Auto : programmes", "تلقائي: البرامج", "אוטומטי: תוכניות"],
    ["Automatic: All", "Automatisch: alles", "Auto : tout", "تلقائي: الكل", "אוטומטי: הכול"],
    ["{} update waiting", "{} Update bereit", "{} mise à jour en attente", "{} تحديث في الانتظار", "עדכון {} ממתין"],
    ["{} updates waiting", "{} Updates bereit", "{} mises à jour en attente", "{} تحديثات في الانتظار", "{} עדכונים ממתינים"],
    ["on its way from the server", "wird vom Server geholt", "en cours de téléchargement", "في الطريق من الخادم", "בדרך מהשרת"],
    ["not installed, on the server", "nicht installiert, auf dem Server", "non installé, sur le serveur", "غير مثبت، على الخادم", "לא מותקן, בשרת"],
    ["not installed", "nicht installiert", "non installé", "غير مثبت", "לא מותקן"],
    ["{} starts at the next restart", "{} startet beim nächsten Neustart", "{} démarrera au prochain redémarrage", "يبدأ {} عند إعادة التشغيل التالية", "{} יופעל בהפעלה מחדש הבאה"],
    ["update from {} to {}", "Update von {} auf {}", "mise à jour de {} vers {}", "تحديث من {} إلى {}", "עדכון מ־{} ל־{}"],
    ["installed for everyone", "für alle installiert", "installé pour tous", "مثبت للجميع", "מותקן לכולם"],
    ["installed for you", "für Sie installiert", "installé pour vous", "مثبت لك", "מותקן עבורך"],
    ["Nothing matches \u{201c}{}\u{201d}.", "Nichts passt zu „{}“.", "Rien ne correspond à « {} ».", "لا شيء يطابق «{}».", "אין התאמה ל״{}״."],
    ["No packages in the catalogs.", "Die Kataloge sind leer.", "Aucun paquet dans les catalogues.", "لا توجد حزم في الفهارس.", "אין חבילות בקטלוגים."],
    ["Nothing installed yet. Open Browse to install an app.", "Noch nichts installiert. Unter „Entdecken“ gibt es Apps.", "Rien d’installé. Ouvrez Parcourir pour installer une app.", "لم يُثبت شيء بعد. افتح تصفح لتثبيت تطبيق.", "עוד לא הותקן דבר. כדי להתקין יישום יש לפתוח את עיון."],
    ["Installed {}", "Installiert: {}", "Installation : {}", "تم تثبيت {}", "הותקן: {}"],
    ["Updated {}", "Aktualisiert: {}", "Mise à jour : {}", "تم تحديث {}", "עודכן: {}"],
    ["Rolled back {}", "Zurückgesetzt: {}", "Retour en arrière : {}", "تمت إعادة {} إلى إصدار سابق", "הוחזר לגרסה קודמת: {}"],
    ["Removed {}", "Entfernt: {}", "Suppression : {}", "تمت إزالة {}", "הוסר: {}"],
    ["Tried {}", "Auf Probe: {}", "Essai : {}", "تمت تجربة {}", "נוסה: {}"],
    ["Recovered {}", "Wiederhergestellt: {}", "Récupération : {}", "تم استرداد {}", "שוחזר: {}"],
    ["{}: failed", "{}: fehlgeschlagen", "{} : échec", "{}: فشل", "{}: נכשל"],
    ["Details", "Details", "Détails", "التفاصيل", "פרטים"],
    ["Install", "Installieren", "Installer", "تثبيت", "התקנה"],
    ["Update", "Aktualisieren", "Mettre à jour", "تحديث", "עדכון"],
    ["Restart", "Neu starten", "Redémarrer", "إعادة التشغيل", "הפעלה מחדש"],
    ["On its way", "Unterwegs", "En chemin", "في الطريق", "בדרך"],
    ["Only you", "Nur Sie", "Vous seul", "أنت فقط", "רק את/ה"],
    ["No installs, updates or removals yet.", "Noch nichts installiert, aktualisiert oder entfernt.", "Aucune installation, mise à jour ou suppression.", "لا تثبيت أو تحديث أو إزالة بعد.", "עוד לא היו התקנות, עדכונים או הסרות."],
    ["Update all ({})", "Alle aktualisieren ({})", "Tout mettre à jour ({})", "تحديث الكل ({})", "לעדכן הכול ({})"],
    ["Check now", "Jetzt suchen", "Vérifier", "تحقق الآن", "בדיקה עכשיו"],
    ["Sort", "Sortierung", "Tri", "الترتيب", "מיון"],
    ["System", "System", "Système", "النظام", "מערכת"],
    ["Command-line tool", "Befehlszeilenprogramm", "Outil en ligne de commande", "أداة سطر أوامر", "כלי לשורת הפקודה"],
    ["App", "App", "App", "تطبيق", "יישום"],
    ["A new version of the system starts when the computer does, on trial first. If it does not run well, the computer goes back to the version it has now, by itself. Your files and programs stay as they are.",
     "Eine neue Version des Systems startet mit dem Computer, zuerst auf Probe. Läuft sie nicht gut, kehrt der Computer von selbst zur jetzigen Version zurück. Ihre Dateien und Programme bleiben, wie sie sind.",
     "Une nouvelle version du système démarre avec l’ordinateur, d’abord à l’essai. Si elle ne fonctionne pas bien, l’ordinateur revient de lui-même à la version actuelle. Vos fichiers et programmes restent inchangés.",
     "يبدأ إصدار جديد من النظام مع بدء الحاسوب، على سبيل التجربة أولًا. إن لم يعمل جيدًا عاد الحاسوب بنفسه إلى الإصدار الحالي. تبقى ملفاتك وبرامجك كما هي.",
     "גרסה חדשה של המערכת מופעלת עם המחשב, תחילה לניסיון. אם לא תפעל כראוי, המחשב יחזור מעצמו לגרסה הנוכחית. הקבצים והתוכניות שלך יישארו כפי שהם."],
    ["Signed with the AuroraOS system key. From {}", "Mit dem Systemschlüssel von AuroraOS signiert. Von {}", "Signé avec la clé système d’AuroraOS. Source : {}", "موقّع بمفتاح نظام AuroraOS. من {}", "חתום במפתח המערכת של AuroraOS. מקור: {}"],
    ["This software asks for access to", "Diese Software fragt nach Zugriff auf", "Ce logiciel demande l’accès à", "يطلب هذا البرنامج الوصول إلى", "התוכנה מבקשת גישה אל"],
    ["Nothing beyond its own folders.", "Nur ihre eigenen Ordner.", "Rien d’autre que ses propres dossiers.", "لا شيء خارج مجلداته.", "דבר מעבר לתיקיות שלה."],
    ["{}: nothing beyond its own folders", "{}: nur ihre eigenen Ordner", "{} : rien d’autre que ses propres dossiers", "{}: لا شيء خارج مجلداته", "{}: דבר מעבר לתיקיות שלה"],
    ["You are asked again when it first needs each one, and you can change this in Settings, Permissions.", "Beim ersten Gebrauch werden Sie jeweils noch einmal gefragt. Ändern lässt es sich unter Einstellungen, Berechtigungen.", "On vous redemandera à la première utilisation de chacun ; vous pouvez changer cela dans Réglages, Autorisations.", "ستُسأل مجددًا عند أول حاجة إلى كل منها، ويمكنك تغيير ذلك في الإعدادات، الأذونات.", "השאלה תישאל שוב בשימוש הראשון בכל אחת, ואפשר לשנות זאת בהגדרות, הרשאות."],
    ["Also installs what it needs: {}", "Installiert mit, was sie braucht: {}", "Installe aussi ce qu’il lui faut : {}", "يثبّت أيضًا ما يحتاجه: {}", "מתקין גם את מה שדרוש: {}"],
    ["{} are fetched from the server first; it is installed when it is here.", "Zuerst werden {} vom Server geholt, dann wird installiert.", "{} sont d’abord téléchargés, puis l’installation se fait.", "تُجلب {} من الخادم أولًا، ثم يجري التثبيت.", "תחילה יורדים {} מהשרת, ואז מתבצעת ההתקנה."],
    ["AuroraOS lists it; its own signature is checked when it is here. From {}", "AuroraOS führt sie auf. Ihre eigene Signatur wird geprüft, wenn sie da ist. Von {}", "AuroraOS le répertorie ; sa signature est vérifiée à l’arrivée. Source : {}", "مدرج لدى AuroraOS، ويُتحقق من توقيعه عند وصوله. من {}", "AuroraOS כולל אותה ברשימה; החתימה שלה נבדקת כשהיא מגיעה. מקור: {}"],
    ["Signed with the AuroraOS build key. From {}", "Mit dem Schlüssel von AuroraOS signiert. Von {}", "Signé avec la clé d’AuroraOS. Source : {}", "موقّع بمفتاح AuroraOS. من {}", "חתום במפתח של AuroraOS. מקור: {}"],
    ["Signed by {}, certified by AuroraOS. From {}", "Signiert von {}, beglaubigt von AuroraOS. Von {}", "Signé par {}, certifié par AuroraOS. Source : {}", "موقّع من {}، ومعتمد من AuroraOS. من {}", "חתום על ידי {}, באישור AuroraOS. מקור: {}"],
    ["Keep {}", "{} behalten", "Garder {}", "الاحتفاظ بـ {}", "להשאיר {}"],
    ["Roll back to {}", "Zurück zu {}", "Revenir à {}", "العودة إلى {}", "חזרה אל {}"],
    ["Back", "Zurück", "Retour", "رجوع", "חזרה"],
    ["This computer runs version {}", "Auf diesem Computer läuft Version {}", "Cet ordinateur utilise la version {}", "يعمل هذا الحاسوب بالإصدار {}", "המחשב הזה פועל בגרסה {}"],
    ["Tools install for everyone (administrator only).", "Werkzeuge werden für alle installiert (nur Administratoren).", "Les outils s’installent pour tous (administrateur seulement).", "تُثبت الأدوات للجميع (للمسؤول فقط).", "כלים מותקנים לכולם (מנהל בלבד)."],
    ["Only for me", "Nur für mich", "Pour moi seul", "لي فقط", "רק בשבילי"],
    ["For everyone", "Für alle", "Pour tous", "للجميع", "לכולם"],
    ["Installs for you only, in ~/Applications.", "Wird nur für Sie installiert, in ~/Applications.", "S’installe pour vous seul, dans ~/Applications.", "يُثبت لك فقط، في ~/Applications.", "יותקן רק עבורך, ב־~/Applications."],
    ["Installed: version {} for everyone", "Installiert: Version {} für alle", "Installé : version {} pour tous", "مثبت: الإصدار {} للجميع", "מותקן: גרסה {} לכולם"],
    ["Installed: version {} for you", "Installiert: Version {} für Sie", "Installé : version {} pour vous", "مثبت: الإصدار {} لك", "מותקן: גרסה {} עבורך"],
    ["About {}", "Über {}", "À propos de {}", "حول {}", "אודות {}"],
    // Signing in, and setting up.
    ["Save this code privately. It will be hidden after 60 seconds.", "Bewahren Sie diesen Code sicher auf. Er verschwindet nach 60 Sekunden.", "Conservez ce code en privé. Il sera masqué après 60 secondes.", "احفظ هذا الرمز بشكل خاص. سيُخفى بعد 60 ثانية.", "יש לשמור את הקוד במקום פרטי. הוא יוסתר אחרי 60 שניות."],
    ["Enter recovery code", "Wiederherstellungscode eingeben", "Saisissez le code de récupération", "أدخل رمز الاسترداد", "יש להזין את קוד השחזור"],
    ["Use the separate recovery-code file that came with your installer.", "Er steht in der eigenen Datei, die zum Installationsmedium gehört.", "Il est dans le fichier séparé fourni avec l’installateur.", "استخدم ملف رمز الاسترداد المنفصل المرفق مع برنامج التثبيت.", "הוא נמצא בקובץ הנפרד שהגיע עם תוכנת ההתקנה."],
    ["One-time setup code", "Einmaliger Einrichtungscode", "Code de configuration à usage unique", "رمز إعداد لمرة واحدة", "קוד הגדרה חד־פעמי"],
    ["Type the 32-character code from the installer builder, then press Enter.", "Den Code aus 32 Zeichen vom Installationsmedium eingeben, dann Enter.", "Saisissez le code de 32 caractères de l’installateur, puis Entrée.", "اكتب الرمز المكوّن من 32 حرفًا من منشئ المثبّت، ثم اضغط Enter.", "יש להקליד את הקוד בן 32 התווים של תוכנת ההתקנה וללחוץ Enter."],
    ["New administrator password", "Neues Administratorpasswort", "Nouveau mot de passe administrateur", "كلمة مرور جديدة للمسؤول", "סיסמת מנהל חדשה"],
    ["Use a unique password, 15 to 64 printable characters.", "Ein eigenes Passwort mit 15 bis 64 druckbaren Zeichen.", "Un mot de passe unique, de 15 à 64 caractères imprimables.", "استخدم كلمة مرور فريدة من 15 إلى 64 حرفًا.", "סיסמה ייחודית, 15 עד 64 תווים."],
    ["Confirm administrator password", "Administratorpasswort bestätigen", "Confirmez le mot de passe", "أكد كلمة مرور المسؤول", "אימות סיסמת המנהל"],
    ["Retype the password and press Enter to create the administrator.", "Passwort wiederholen und mit Enter den Administrator anlegen.", "Saisissez-le à nouveau, puis Entrée pour créer l’administrateur.", "أعد كتابة كلمة المرور واضغط Enter لإنشاء المسؤول.", "יש להקליד שוב את הסיסמה וללחוץ Enter ליצירת המנהל."],
    ["No usable account data or setup record. Check the disk and installation media.", "Keine brauchbaren Konten oder Einrichtungsdaten. Laufwerk und Installationsmedium prüfen.", "Aucun compte ni donnée de configuration utilisable. Vérifiez le disque et le support d’installation.", "لا توجد بيانات حسابات أو إعداد صالحة. تحقق من القرص ووسيط التثبيت.", "אין נתוני חשבונות או הגדרה שמישים. יש לבדוק את הכונן ואת מדיית ההתקנה."],
    ["Enter password", "Passwort eingeben", "Mot de passe", "أدخل كلمة المرور", "יש להזין סיסמה"],
    ["Type your password and press Enter  ·  Left and Right switch account", "Passwort eingeben und Enter drücken  ·  Links und Rechts wechseln das Konto", "Saisissez le mot de passe, puis Entrée  ·  Gauche et Droite changent de compte", "اكتب كلمة المرور واضغط Enter  ·  اليسار واليمين يبدّلان الحساب", "יש להקליד סיסמה וללחוץ Enter  ·  שמאלה וימינה מחליפים חשבון"],
    ["Hide code and return to setup  ·  Enter", "Code verbergen und zurück  ·  Enter", "Masquer le code et revenir  ·  Entrée", "إخفاء الرمز والعودة إلى الإعداد  ·  Enter", "הסתרת הקוד וחזרה להגדרה  ·  Enter"],
    ["Return to setup  ·  Esc", "Zurück zur Einrichtung  ·  Esc", "Retour à la configuration  ·  Échap", "العودة إلى الإعداد  ·  Esc", "חזרה להגדרה  ·  Esc"],
    ["Reset Setup Code  ·  Tab", "Einrichtungscode erneuern  ·  Tab", "Nouveau code de configuration  ·  Tab", "إعادة تعيين رمز الإعداد  ·  Tab", "איפוס קוד ההגדרה  ·  Tab"],
    ["Sleep", "Ruhezustand", "Veille", "سكون", "שינה"],
    ["Shut Down", "Ausschalten", "Éteindre", "إيقاف التشغيل", "כיבוי"],
    ["Your new setup code", "Ihr neuer Einrichtungscode", "Votre nouveau code de configuration", "رمز الإعداد الجديد", "קוד ההגדרה החדש שלך"],
    ["Reset Setup Code", "Einrichtungscode erneuern", "Nouveau code de configuration", "إعادة تعيين رمز الإعداد", "איפוס קוד ההגדרה"],
    ["Create the administrator", "Administrator anlegen", "Créer l’administrateur", "إنشاء المسؤول", "יצירת המנהל"],
    ["Step {} of 3  ·  Esc starts over", "Schritt {} von 3  ·  Esc beginnt von vorn", "Étape {} sur 3  ·  Échap recommence", "الخطوة {} من 3  ·  Esc للبدء من جديد", "שלב {} מתוך 3  ·  Esc מתחיל מחדש"],
    ["Administrator", "Administrator", "Administrateur", "مسؤول", "מנהל"],
    ["Standard user", "Standardbenutzer", "Utilisateur standard", "مستخدم عادي", "משתמש רגיל"],
    ["Checking recovery code…", "Code wird geprüft…", "Vérification du code…", "جارٍ التحقق من رمز الاسترداد…", "קוד השחזור נבדק…"],
    ["Creating administrator…", "Administrator wird angelegt…", "Création de l’administrateur…", "جارٍ إنشاء المسؤول…", "המנהל נוצר…"],
    ["Checking password…", "Passwort wird geprüft…", "Vérification du mot de passe…", "جارٍ التحقق من كلمة المرور…", "הסיסמה נבדקת…"],
    ["Administrator created. Sign in with your new password.", "Administrator angelegt. Melden Sie sich mit dem neuen Passwort an.", "Administrateur créé. Connectez-vous avec le nouveau mot de passe.", "أُنشئ المسؤول. سجّل الدخول بكلمة المرور الجديدة.", "המנהל נוצר. אפשר להיכנס עם הסיסמה החדשה."],
    ["Welcome back, {}", "Willkommen zurück, {}", "Bon retour, {}", "مرحبًا بعودتك، {}", "ברוך שובך, {}"],
    ["Signed in  ·  your private files are unlocked", "Angemeldet  ·  Ihre privaten Dateien sind entsperrt", "Connecté  ·  vos fichiers privés sont déverrouillés", "تم تسجيل الدخول  ·  ملفاتك الخاصة مفتوحة", "מחובר  ·  הקבצים הפרטיים שלך פתוחים"],
    ["Your session kept running while you were away", "Ihre Sitzung lief weiter, während Sie weg waren", "Votre session a continué en votre absence", "استمرت جلستك في غيابك", "ההפעלה שלך המשיכה בהיעדרך"],
    ["People", "Personen", "Personnes", "الأشخاص", "אנשים"],
    // Task Manager.
    ["Disk activity", "Laufwerksaktivität", "Activité du disque", "نشاط القرص", "פעילות הכונן"],
    ["Disk throughput", "Laufwerksdurchsatz", "Débit du disque", "معدل نقل القرص", "קצב העברת הכונן"],
    ["No physical storage data", "Keine Daten vom Laufwerk", "Aucune donnée du disque", "لا توجد بيانات عن التخزين", "אין נתוני אחסון"],
    ["Hardware", "Geräte", "Matériel", "العتاد", "חומרה"],
    ["No hardware telemetry", "Keine Gerätedaten", "Aucune donnée matérielle", "لا توجد بيانات عن العتاد", "אין נתוני חומרה"],
    ["Confirm end", "Beenden?", "Terminer ?", "تأكيد الإنهاء", "אישור סיום"],
    ["End process", "Beenden", "Terminer", "إنهاء العملية", "סיום התהליך"],
    ["Confirm", "Bestätigen", "Confirmer", "تأكيد", "אישור"],
    ["Confirm restart", "Neu starten?", "Redémarrer ?", "تأكيد إعادة التشغيل", "אישור הפעלה מחדש"],
    ["Confirm stop", "Stoppen?", "Arrêter ?", "تأكيد الإيقاف", "אישור עצירה"],
    ["Start", "Starten", "Démarrer", "بدء", "הפעלה"],
    ["Resource utilization", "Auslastung", "Utilisation des ressources", "استخدام الموارد", "ניצול משאבים"],
    ["Live kernel measurements for CPU, RAM, storage, and connected hardware", "Messwerte des Kernels zu Prozessor, Speicher, Laufwerken und Geräten", "Mesures du noyau : processeur, mémoire, disques et matériel connecté", "قياسات مباشرة من النواة للمعالج والذاكرة والتخزين والعتاد", "מדידות חיות של הליבה: מעבד, זיכרון, אחסון וחומרה"],
    ["Waiting for sample", "Warten auf Messwert", "En attente de mesure", "في انتظار قياس", "ממתין למדידה"],
    ["Unavailable", "Nicht verfügbar", "Indisponible", "غير متاح", "לא זמין"],
    ["System CPU", "Prozessor", "Processeur", "المعالج", "מעבד"],
    ["Kernel heap", "Kernel-Speicher", "Tas du noyau", "ذاكرة النواة", "זיכרון הליבה"],
    ["Visible processes", "Sichtbare Prozesse", "Processus visibles", "العمليات الظاهرة", "תהליכים גלויים"],
    ["System CPU history · all online cores", "Prozessorverlauf · alle Kerne", "Historique du processeur · tous les cœurs", "سجل المعالج · كل الأنوية", "היסטוריית המעבד · כל הליבות"],
    ["Memory telemetry unavailable", "Keine Speicherdaten", "Aucune donnée de mémoire", "بيانات الذاكرة غير متاحة", "נתוני זיכרון אינם זמינים"],
    ["Audio output ready", "Tonausgabe bereit", "Sortie audio prête", "إخراج الصوت جاهز", "יציאת השמע מוכנה"],
    ["No active audio output", "Keine Tonausgabe", "Aucune sortie audio active", "لا يوجد إخراج صوت نشط", "אין יציאת שמע פעילה"],
    ["Ethernet: {} Mb/s", "Ethernet: {} Mbit/s", "Ethernet : {} Mbit/s", "إيثرنت: {} ميغابت/ث", "רשת קווית: {} מגה־סיביות לשנייה"],
    ["Ethernet: link down", "Ethernet: keine Verbindung", "Ethernet : lien coupé", "إيثرنت: لا اتصال", "רשת קווית: אין קישור"],
    ["No Ethernet telemetry", "Keine Ethernet-Daten", "Aucune donnée Ethernet", "لا توجد بيانات إيثرنت", "אין נתוני רשת קווית"],
    ["{} online cores · includes desktop", "{} Kerne · mit Desktop", "{} cœurs actifs · bureau compris", "{} أنوية عاملة · يشمل سطح المكتب", "{} ליבות פעילות · כולל שולחן העבודה"],
    ["Time servicing block I/O", "Zeit für Lese- und Schreibaufträge", "Temps consacré aux entrées-sorties", "وقت خدمة الإدخال والإخراج", "זמן טיפול בקלט ופלט"],
    ["No engine counters from driver", "Keine Zähler vom Treiber", "Aucun compteur du pilote", "لا عدادات من برنامج التشغيل", "אין מונים ממנהל ההתקן"],
    ["Read {}", "Gelesen {}", "Lu {}", "قراءة {}", "קריאה {}"],
    ["Write {}", "Geschrieben {}", "Écrit {}", "كتابة {}", "כתיבה {}"],
    ["GPU-engine busy time", "Auslastung der Grafikeinheit", "Temps d’occupation du GPU", "وقت انشغال وحدة الرسوم", "זמן פעילות של יחידת הגרפיקה"],
    ["No engine telemetry", "Keine Daten der Grafikeinheit", "Aucune donnée du GPU", "لا بيانات من وحدة الرسوم", "אין נתונים מיחידת הגרפיקה"],
    ["No data", "Keine Daten", "Aucune donnée", "لا بيانات", "אין נתונים"],
    ["60s ago", "vor 60 s", "il y a 60 s", "قبل 60 ث", "לפני 60 שניות"],
    ["Now", "Jetzt", "Maintenant", "الآن", "עכשיו"],
    ["Throughput counts completed transfers. Unavailable counters are never plotted as zero.", "Der Durchsatz zählt abgeschlossene Übertragungen. Fehlende Zähler werden nie als null gezeichnet.", "Le débit compte les transferts terminés. Un compteur absent n’est jamais tracé comme nul.", "يحسب معدل النقل العمليات المكتملة. لا تُرسم العدادات غير المتاحة كصفر.", "הקצב סופר העברות שהושלמו. מונים שאינם זמינים לעולם אינם מצוירים כאפס."],
    ["Graphs cover the last 60 seconds.", "Die Kurven zeigen die letzten 60 Sekunden.", "Les courbes couvrent les 60 dernières secondes.", "تغطي الرسوم آخر 60 ثانية.", "הגרפים מציגים את 60 השניות האחרונות."],
    ["Scheduler data · refreshed once a second", "Daten des Schedulers · jede Sekunde neu", "Données de l’ordonnanceur · chaque seconde", "بيانات المجدول · تُحدّث كل ثانية", "נתוני המתזמן · מתעדכנים בכל שנייה"],
    ["Live previews · select to switch or restore", "Live-Vorschau · auswählen zum Wechseln oder Zurückholen", "Aperçus en direct · choisissez pour basculer ou restaurer", "معاينات مباشرة · اختر للتبديل أو الاستعادة", "תצוגות חיות · יש לבחור כדי לעבור או לשחזר"],
    ["Live history · sampled about once a second", "Verlauf · etwa jede Sekunde gemessen", "Historique · mesuré environ chaque seconde", "سجل مباشر · يُقاس كل ثانية تقريبًا", "היסטוריה חיה · נמדדת בערך פעם בשנייה"],
    ["Space or Esc goes back to the list", "Leertaste oder Esc führt zur Liste zurück", "Espace ou Échap ramène à la liste", "المسافة أو Esc للعودة إلى القائمة", "רווח או Esc מחזירים לרשימה"],
    ["Enter restarts · S starts or stops · Space shows details", "Enter startet neu · S startet oder stoppt · Leertaste zeigt Details", "Entrée relance · S démarre, arrête · Espace : détails", "Enter يعيد التشغيل · S يبدأ أو يوقف · المسافة تعرض التفاصيل", "Enter מפעיל מחדש · S מפעיל או עוצר · רווח מציג פרטים"],
    ["Terminal input hidden", "Eingabe im Terminal verborgen", "Saisie du Terminal masquée", "إدخال الطرفية مخفي", "הקלט במסוף מוסתר"],
    ["Live", "Live", "En direct", "مباشر", "חי"],
    ["Minimized", "Minimiert", "Réduite", "مصغّرة", "ממוזער"],
    ["No visible processes", "Keine sichtbaren Prozesse", "Aucun processus visible", "لا توجد عمليات ظاهرة", "אין תהליכים גלויים"],
    ["No report from the service manager", "Kein Bericht vom Dienstmanager", "Aucun rapport du gestionnaire de services", "لا تقرير من مدير الخدمات", "אין דיווח ממנהל השירותים"],
    ["No other open windows", "Keine anderen Fenster offen", "Aucune autre fenêtre ouverte", "لا نوافذ أخرى مفتوحة", "אין חלונות פתוחים אחרים"],
    ["Previous", "Vorige", "Précédent", "السابق", "הקודם"],
    ["Next", "Nächste", "Suivant", "التالي", "הבא"],
    ["Previous page", "Vorige Seite", "Page précédente", "الصفحة السابقة", "העמוד הקודם"],
    ["Next page", "Nächste Seite", "Page suivante", "الصفحة التالية", "העמוד הבא"],
    ["Confirm to end the process", "Zum Beenden des Prozesses bestätigen", "Confirmez pour terminer le processus", "أكّد لإنهاء العملية", "יש לאשר כדי לסיים את התהליך"],
    ["Confirm to stop the service", "Zum Stoppen des Dienstes bestätigen", "Confirmez pour arrêter le service", "أكّد لإيقاف الخدمة", "יש לאשר כדי לעצור את השירות"],
    ["Confirm to restart the service", "Zum Neustarten des Dienstes bestätigen", "Confirmez pour redémarrer le service", "أكّد لإعادة تشغيل الخدمة", "יש לאשר כדי להפעיל מחדש את השירות"],
    ["Page {} of {}", "Seite {} von {}", "Page {} sur {}", "الصفحة {} من {}", "עמוד {} מתוך {}"],
    ["{} visible", "{} sichtbar", "{} visibles", "الظاهرة: {}", "{} גלויים"],
    ["{} services", "{} Dienste", "{} services", "الخدمات: {}", "{} שירותים"],
    ["{} open", "{} offen", "{} ouvertes", "المفتوحة: {}", "{} פתוחים"],
    ["Resources", "Ressourcen", "Ressources", "الموارد", "משאבים"],
    ["Details of {}", "Details zu {}", "Détails de {}", "تفاصيل {}", "פרטים על {}"],
    ["Open windows", "Offene Fenster", "Fenêtres ouvertes", "النوافذ المفتوحة", "חלונות פתוחים"],
    ["PID {}, {}, {}, {} ms of CPU", "PID {}, {}, {}, {} ms Prozessorzeit", "PID {}, {}, {}, {} ms de processeur", "PID {}، {}، {}، {} م‌ث من المعالج", "PID {}, {}, {}, {} אלפיות שנייה של מעבד"],
    ["End PID {}? Confirm to proceed.", "PID {} beenden? Bitte bestätigen.", "Terminer le PID {} ? Confirmez pour continuer.", "إنهاء PID {}؟ أكّد للمتابعة.", "לסיים את PID {}? יש לאשר כדי להמשיך."],
    ["Stop {}? Confirm to proceed.", "{} stoppen? Bitte bestätigen.", "Arrêter {} ? Confirmez pour continuer.", "إيقاف {}؟ أكّد للمتابعة.", "לעצור את {}? יש לאשר כדי להמשיך."],
    ["Restart {}? Confirm to proceed.", "{} neu starten? Bitte bestätigen.", "Redémarrer {} ? Confirmez pour continuer.", "إعادة تشغيل {}؟ أكّد للمتابعة.", "להפעיל מחדש את {}? יש לאשר כדי להמשיך."],
    ["Stopping {}", "{} wird gestoppt", "Arrêt de {}", "جارٍ إيقاف {}", "{} נעצר"],
    ["Starting {}", "{} wird gestartet", "Démarrage de {}", "جارٍ بدء {}", "{} מופעל"],
    ["Restarting {}", "{} wird neu gestartet", "Redémarrage de {}", "جارٍ إعادة تشغيل {}", "{} מופעל מחדש"],
    // Files, Notes, Player, Terminal.
    ["Aurora Disk", "Aurora-Volume", "Disque Aurora", "قرص Aurora", "כונן Aurora"],
    ["You can't open this folder", "Sie dürfen diesen Ordner nicht öffnen", "Vous ne pouvez pas ouvrir ce dossier", "لا يمكنك فتح هذا المجلد", "אין לך אפשרות לפתוח את התיקייה"],
    ["This folder is empty", "Dieser Ordner ist leer", "Ce dossier est vide", "هذا المجلد فارغ", "התיקייה ריקה"],
    ["Folders", "Ordner", "Dossiers", "المجلدات", "תיקיות"],
    ["Places", "Orte", "Emplacements", "الأماكن", "מיקומים"],
    ["Path", "Pfad", "Chemin", "المسار", "נתיב"],
    ["Private", "Privat", "Privé", "خاص", "פרטי"],
    ["Private · encrypted", "Privat · verschlüsselt", "Privé · chiffré", "خاص · مشفّر", "פרטי · מוצפן"],
    ["Untitled", "Ohne Titel", "Sans titre", "بلا عنوان", "ללא שם"],
    ["Cannot open this document: {}", "Dieses Dokument lässt sich nicht öffnen: {}", "Impossible d’ouvrir ce document : {}", "لا يمكن فتح هذا المستند: {}", "לא ניתן לפתוח את המסמך: {}"],
    ["Cannot play this file", "Diese Datei lässt sich nicht abspielen", "Impossible de lire ce fichier", "لا يمكن تشغيل هذا الملف", "לא ניתן לנגן את הקובץ"],
    ["Nothing is open", "Nichts geöffnet", "Rien n’est ouvert", "لا شيء مفتوح", "דבר אינו פתוח"],
    ["Audio", "Ton", "Audio", "صوت", "שמע"],
    ["The sound failed; playing silently", "Der Ton ist ausgefallen, Wiedergabe ohne Ton", "Le son a échoué ; lecture muette", "تعطل الصوت، والتشغيل صامت", "הצליל נכשל; ההפעלה שקטה"],
    ["Finished", "Zu Ende", "Terminé", "انتهى", "הסתיים"],
    ["Playing", "Wiedergabe", "Lecture", "قيد التشغيل", "מנגן"],
    ["Paused", "Pause", "En pause", "متوقف مؤقتًا", "מושהה"],
    ["In sync · {} dropped", "Synchron · {} ausgelassen", "Synchronisé · {} perdues", "متزامن · أُسقطت {}", "מסונכרן · {} דולגו"],
    ["Play", "Wiedergeben", "Lire", "تشغيل", "הפעלה"],
    ["Pause", "Pause", "Pause", "إيقاف مؤقت", "השהיה"],
    ["Position", "Position", "Position", "الموضع", "מיקום"],
    ["Command line", "Befehlszeile", "Ligne de commande", "سطر الأوامر", "שורת הפקודה"],
    ["{}, caret at {}", "{}, Cursor bei {}", "{}, curseur à {}", "{}، المؤشر عند {}", "{}, הסמן במקום {}"],
    ["About this system", "Über dieses System", "À propos de ce système", "حول هذا النظام", "אודות המערכת"],
    // The bar, the shelf, and the rest.
    ["Bar", "Leiste", "Barre", "الشريط", "סרגל"],
    ["Clock", "Uhr", "Horloge", "الساعة", "שעון"],
    // The apps that come with the system (they say the same of themselves).
    ["Text Editor", "Texteditor", "Éditeur de texte", "محرر النصوص", "עורך טקסט"],
    ["Pictures", "Bilder", "Images", "الصور", "תמונות"],
    ["PDF Viewer", "PDF-Betrachter", "Lecteur PDF", "عارض PDF", "מציג PDF"],
    ["Fractals", "Fraktale", "Fractales", "كسوريات", "פרקטלים"],
    ["Models", "Modelle", "Modèles", "مجسمات", "מודלים"],
    ["Calculator", "Rechner", "Calculatrice", "الآلة الحاسبة", "מחשבון"],
    ["Shelf", "Ablage", "Étagère", "الرف", "מדף"],
    ["Search or run a command", "Suchen oder Befehl ausführen", "Chercher ou lancer une commande", "ابحث أو شغّل أمرًا", "חיפוש או הפעלת פקודה"],
    ["Ctrl Space", "Strg Leertaste", "Ctrl Espace", "Ctrl مسافة", "Ctrl רווח"],
    ["{} quit unexpectedly", "{} wurde unerwartet beendet", "{} a quitté de façon inattendue", "أُغلق {} على نحو غير متوقع", "{} נסגר באופן לא צפוי"],
    ["The next tab of a window", "Nächste Registerkarte eines Fensters", "L’onglet suivant d’une fenêtre", "علامة التبويب التالية في النافذة", "הלשונית הבאה של חלון"],
    ["The next control of a window, the one before", "Nächstes Element eines Fensters, voriges", "L’élément suivant d’une fenêtre, le précédent", "عنصر التحكم التالي في النافذة، والسابق", "הפקד הבא בחלון, והקודם"],
    ["Lock Screen", "Bildschirm sperren", "Verrouiller l’écran", "قفل الشاشة", "נעילת המסך"],
    ["Sign Out", "Abmelden", "Se déconnecter", "تسجيل الخروج", "יציאה מהחשבון"],
    ["Sign out?", "Abmelden?", "Se déconnecter ?", "تسجيل الخروج؟", "לצאת מהחשבון?"],
    ["The programs that you have open are closed.", "Die offenen Programme werden geschlossen.", "Les programmes ouverts seront fermés.", "سيتم إغلاق البرامج المفتوحة.", "התוכניות הפתוחות ייסגרו."],
    ["{} now, {} from {}", "Jetzt {}, {} ab {}", "{} à présent, {} dès le {}", "الآن {}، و{} من {}", "כעת {}, ‏{} החל ב־{}"],
    ["on USB", "am USB", "sur USB", "على USB", "‏ב־USB"],
    ["{}, encrypted", "{}, verschlüsselt", "{}, chiffré", "{}، مشفّرة", "{}, מוצפנת"],
    ["{}  ·  Rust microkernel", "{}  ·  Mikrokernel in Rust", "{}  ·  micronoyau en Rust", "{}  ·  نواة مصغّرة بلغة Rust", "{}  ·  מיקרו־ליבה ב־Rust"],
    ["{} of {}", "{} von {}", "{} sur {}", "{} من {}", "{} מתוך {}"],
    ["default", "Standard", "par défaut", "الافتراضية", "ברירת מחדל"],
    // Headings, kinds of files, states.
    ["PLACES", "ORTE", "EMPLACEMENTS", "الأماكن", "מיקומים"],
    ["SHARED", "GETEILT", "PARTAGÉS", "المشتركة", "משותפים"],
    ["DEVICES", "GERÄTE", "APPAREILS", "الأجهزة", "התקנים"],
    ["NAME", "NAME", "NOM", "الاسم", "שם"],
    ["CHANGED", "GEÄNDERT", "MODIFIÉ", "التعديل", "שינוי"],
    ["KIND", "ART", "TYPE", "النوع", "סוג"],
    ["Folder", "Ordner", "Dossier", "مجلد", "תיקייה"],
    ["Folders as Cards", "Ordner als Karten", "Dossiers en cartes", "المجلدات كبطاقات", "תיקיות ככרטיסים"],
    ["Everything as a List", "Alles als Liste", "Tout en liste", "الكل كقائمة", "הכול כרשימה"],
    ["Everything as Cards", "Alles als Karten", "Tout en cartes", "الكل كبطاقات", "הכול ככרטיסים"],
    ["Sort by Name", "Nach Name sortieren", "Trier par nom", "ترتيب حسب الاسم", "מיון לפי שם"],
    ["Sort by Date Changed", "Nach Änderungsdatum sortieren", "Trier par date de modification", "ترتيب حسب تاريخ التعديل", "מיון לפי תאריך השינוי"],
    ["Sort by Kind", "Nach Art sortieren", "Trier par type", "ترتيب حسب النوع", "מיון לפי סוג"],
    ["Sort by Size", "Nach Größe sortieren", "Trier par taille", "ترتيب حسب الحجم", "מיון לפי גודל"],
    ["The Other Way Round", "Andersherum", "Dans l’autre sens", "بالعكس", "בסדר הפוך"],
    ["ascending", "aufsteigend", "croissant", "تصاعدي", "סדר עולה"],
    ["descending", "absteigend", "décroissant", "تنازلي", "סדר יורד"],
    ["ACCESS", "ZUGRIFF", "ACCÈS", "الوصول", "גישה"],
    ["SIZE", "GRÖSSE", "TAILLE", "الحجم", "גודל"],
    ["TOP RESULTS", "BESTE TREFFER", "MEILLEURS RÉSULTATS", "أفضل النتائج", "תוצאות מובילות"],
    ["FIRST-BOOT SETUP", "ERSTE EINRICHTUNG", "PREMIÈRE CONFIGURATION", "الإعداد الأول", "הגדרה ראשונה"],
    ["SIGN-IN UNAVAILABLE", "ANMELDUNG NICHT MÖGLICH", "CONNEXION INDISPONIBLE", "تسجيل الدخول غير متاح", "הכניסה אינה זמינה"],
    ["WELCOME BACK", "WILLKOMMEN ZURÜCK", "BON RETOUR", "مرحبًا بعودتك", "ברוך שובך"],
    ["LAST 60 SECONDS  ·  SYSTEM TOTALS", "LETZTE 60 SEKUNDEN  ·  GANZES SYSTEM", "60 DERNIÈRES SECONDES  ·  TOUT LE SYSTÈME", "آخر 60 ثانية  ·  النظام كله", "60 השניות האחרונות  ·  כל המערכת"],
    ["PROCESS", "PROZESS", "PROCESSUS", "العملية", "תהליך"],
    ["OWNER", "BESITZER", "PROPRIÉTAIRE", "المالك", "בעלים"],
    ["STATE", "ZUSTAND", "ÉTAT", "الحالة", "מצב"],
    ["CPU MS", "CPU MS", "CPU MS", "المعالج م‌ث", "מעבד (ms)"],
    ["PAGES", "SEITEN", "PAGES", "الصفحات", "דפים"],
    ["FILES", "DATEIEN", "FICHIERS", "الملفات", "קבצים"],
    ["NETWORK", "NETZWERK", "RÉSEAU", "الشبكة", "רשת"],
    ["SERVICE", "DIENST", "SERVICE", "الخدمة", "שירות"],
    ["DETAILS", "DETAILS", "DÉTAILS", "التفاصيل", "פרטים"],
    ["Built in, sealed", "Gehört zum System, versiegelt", "Intégrée, scellée", "مدمج ومختوم", "מובנה וחתום"],
    ["{} folder", "{} Ordner", "{} dossier", "المجلدات: {}", "תיקיות: {}"],
    ["{} folders", "{} Ordner", "{} dossiers", "{} مجلدات", "{} תיקיות"],
    ["Application", "Programm", "Application", "تطبيق", "יישום"],
    ["Text", "Text", "Texte", "نص", "טקסט"],
    ["Log", "Protokoll", "Journal", "سجل", "יומן"],
    ["Image", "Bild", "Image", "صورة", "תמונה"],
    ["Video", "Video", "Vidéo", "فيديو", "וידאו"],
    ["Gzip archive", "Gzip-Archiv", "Archive gzip", "أرشيف gzip", "ארכיון gzip"],
    ["Archive", "Archiv", "Archive", "أرشيف", "ארכיון"],
    ["Spreadsheet", "Tabelle", "Tableau", "جدول بيانات", "גיליון נתונים"],
    ["Code", "Code", "Code", "شفرة", "קוד"],
    ["3D model", "3D-Modell", "Modèle 3D", "مجسم ثلاثي الأبعاد", "מודל תלת־ממדי"],
    ["Disk image", "Abbild", "Image disque", "صورة قرص", "תמונת כונן"],
    ["Program", "Programm", "Programme", "برنامج", "תוכנית"],
    ["Document", "Dokument", "Document", "مستند", "מסמך"],
    ["running", "läuft", "en cours", "يعمل", "פועל"],
    ["ready", "bereit", "prêt", "جاهز", "מוכן"],
    ["sleeping", "schläft", "en sommeil", "نائم", "ישן"],
    ["waiting", "wartet", "en attente", "ينتظر", "ממתין"],
    ["paging", "lädt", "pagination", "يحمّل", "טוען"],
    ["input", "Eingabe", "saisie", "إدخال", "קלט"],
    ["in call", "im Aufruf", "en appel", "في استدعاء", "בקריאה"],
    ["setup", "Aufbau", "préparation", "إعداد", "בהכנה"],
    ["ending", "endet", "se termine", "ينتهي", "מסתיים"],
    ["stopped", "gestoppt", "arrêté", "متوقف", "עצור"],
    ["inactive", "inaktiv", "inactif", "غير نشط", "לא פעיל"],
    ["idle", "ruht", "au repos", "خامل", "במנוחה"],
    ["starting", "startet", "démarre", "يبدأ", "מופעל"],
    ["backoff", "Pause", "temporisé", "مهلة", "בהשהיה"],
    ["stopping", "stoppt", "s’arrête", "يتوقف", "נעצר"],
    ["done", "fertig", "fini", "انتهى", "הסתיים"],
    ["failed", "fehlgeschlagen", "échec", "فشل", "נכשל"],
    ["blocked", "blockiert", "bloqué", "محظور", "חסום"],
    ["yours {}", "eigener {}", "à vous {}", "لك {}", "שלך {}"],
    // Find.
    ["Find files, apps and settings", "Dateien, Apps und Einstellungen suchen", "Cherchez fichiers, apps et réglages", "ابحث عن ملفات وتطبيقات وإعدادات", "חיפוש קבצים, יישומים והגדרות"],
    ["Type to search your Home, Public folders, apps and settings", "Tippen, um eigene und öffentliche Ordner, Apps und Einstellungen zu durchsuchen", "Tapez pour chercher dans vos dossiers, les dossiers publics, les apps et les réglages", "اكتب للبحث في مجلداتك والمجلدات العامة والتطبيقات والإعدادات", "אפשר להקליד כדי לחפש בתיקיות שלך, בתיקיות הציבוריות, ביישומים ובהגדרות"],
    ["No results for \"{}\" in places you can access", "Nichts zu „{}“ an Orten, die Sie öffnen dürfen", "Aucun résultat pour « {} » dans les lieux accessibles", "لا نتائج لـ «{}» في الأماكن المتاحة لك", "אין תוצאות עבור ״{}״ במקומות הנגישים לך"],
    ["Admin: searching every account and public folder", "Administrator: alle Konten und öffentlichen Ordner", "Administrateur : tous les comptes et dossiers publics", "مسؤول: البحث في كل الحسابات والمجلدات العامة", "מנהל: חיפוש בכל החשבונות והתיקיות הציבוריות"],
    ["Searching {}'s files and public folders only", "Nur Dateien von {} und öffentliche Ordner", "Seulement les fichiers de {} et les dossiers publics", "البحث في ملفات {} والمجلدات العامة فقط", "חיפוש רק בקבצים של {} ובתיקיות הציבוריות"],
    ["↑↓ select   Enter open   Esc close", "↑↓ wählen   Enter öffnen   Esc schließen", "↑↓ choisir   Entrée ouvrir   Échap fermer", "↑↓ اختيار   Enter فتح   Esc إغلاق", "↑↓ בחירה   Enter פתיחה   Esc סגירה"],
];

/// The days from Monday, and the months, as they are written out: with the date on the sign-in screen.
const DAYS: [[&str; 7]; 5] = [
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"],
    ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"],
    ["الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت", "الأحد"],
    ["יום שני", "יום שלישי", "יום רביעי", "יום חמישי", "יום שישי", "יום שבת", "יום ראשון"],
];
const MONTHS: [[&str; 12]; 5] = [
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"],
    ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"],
    ["يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو", "يوليو", "أغسطس", "سبتمبر", "أكتوبر", "نوفمبر", "ديسمبر"],
    ["בינואר", "בפברואר", "במרץ", "באפריל", "במאי", "ביוני", "ביולי", "באוגוסט", "בספטמבר", "באוקטובר", "בנובמבר", "בדצמבר"],
];

/// The bar's clock ([`crate::Locale::bar_clock`], in any locale's language) as the sign-in screen shows it: the time, and the date
/// written out in the locale's language ("Sunday, 29 November").
pub fn long_clock(l: &crate::Locale, bar: &str) -> Option<(String, String)> {
    let (date, time) = bar.split_once("  ")?;
    let (d, m, n) = crate::LOCALES.iter().find_map(|k| {
        let (d, rest) = k.weekdays.iter().enumerate().find_map(|(i, w)| Some((i, date.strip_prefix(w)?.strip_prefix(' ')?)))?;
        let digits = |t: &str| t.chars().filter_map(|c| c.to_digit(10).or_else(|| (c as u32).checked_sub(k.zero? as u32).filter(|d| *d < 10))).fold(0, |n, d| (n * 10 + d) % 100);
        let (m, n) = k.months.iter().enumerate().find_map(|(i, m)| rest.strip_suffix(m).or_else(|| rest.strip_prefix(m)).map(|r| (i, digits(r))))?;
        (n > 0).then_some((d, m, n))
    })?;
    let c = column(l);
    let (day, month, n) = (DAYS[c][d], MONTHS[c][m], l.digits(&alloc::format!("{}", n)));
    let date = match c {
        1 => alloc::format!("{}, {}. {}", day, n, month),
        2 => alloc::format!("{} {} {}", day, n, month),
        3 => alloc::format!("{}، {} {}", day, n, month),
        _ if l.tag == "en-US" => alloc::format!("{}, {} {}", day, month, n),
        _ => alloc::format!("{}, {} {}", day, n, month),
    };
    Some((String::from(time.trim()), date))
}

/// `form` in the locale's language with `values` where its `{}` stand. In a language written from the right, what is Latin in it (a
/// name, a size, a command in backquotes) is marked to stay in one piece, and the line to go from the right though it may begin so.
pub fn fill<'a>(l: &crate::Locale, form: &str, values: impl IntoIterator<Item = &'a str>) -> String {
    let (mut out, mut values, mut quoted) = (String::with_capacity(form.len() + 32), values.into_iter(), false);
    for (i, part) in form.split("{}").enumerate() {
        if i > 0 {
            let v = values.next().unwrap_or("");
            if l.rtl && !quoted { piece(&mut out, v) } else { out.push_str(v) }
        }
        for c in part.chars() {
            let mark = l.rtl && c == '`';
            if mark && !quoted { out.push(LRM); }
            out.push(c);
            if mark && quoted { out.push(LRM); }
            quoted ^= mark;
        }
    }
    if out.contains(LRM) && !out.starts_with(RLM) { out.insert(0, RLM); }
    out
}
const LRM: char = '\u{200E}';
const RLM: char = '\u{200F}';

fn piece(out: &mut String, v: &str) {
    let right = |c: char| ('\u{590}'..'\u{900}').contains(&c);
    let marked = v.contains(char::is_alphabetic) && !v.contains(right);
    if marked { out.push(LRM); }
    out.push_str(v);
    if marked { out.push(LRM); }
}

pub(crate) fn column(l: &crate::Locale) -> usize { match l.tag.split('-').next().unwrap_or("en") { "de" => 1, "fr" => 2, "ar" => 3, "he" => 4, _ => 0 } }

/// The text in the locale's language, if it is one of these or of the menus'.
pub fn word(l: &crate::Locale, english: &str) -> Option<&'static str> {
    let c = column(l);
    WORDS.iter().find(|r| r[0] == english).map(|r| r[c]).or_else(|| crate::menus::menu(l, english))
}

/// Every word in the locale's language (for a test that the fonts can draw them).
pub fn all(l: &crate::Locale) -> impl Iterator<Item = &'static str> + use<> { let c = column(l); WORDS.iter().map(move |r| r[c]).chain(DAYS[c]).chain(MONTHS[c]) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_written_out() {
        let l = |tag: &str| crate::find(tag).unwrap();
        for by in crate::LOCALES.iter() {
            let bar = by.bar_clock(6, 29, 11, 21, 5);
            for (tag, date) in [("en-GB", "Sunday, 29 November"), ("en-US", "Sunday, November 29"), ("de-DE", "Sonntag, 29. November"), ("fr-FR", "dimanche 29 novembre"), ("ar-EG", "الأحد، ٢٩ نوفمبر"), ("he-IL", "יום ראשון, 29 בנובמבר")] {
                assert_eq!(long_clock(&l(tag), &bar), Some((by.time(21, 5), String::from(date))), "{bar}");
            }
            // Every day and month is found again.
            for m in 1..=12 { for d in 0..7 { assert_eq!(long_clock(&l("de"), &by.bar_clock(d, 3, m, 0, 0)).unwrap().1, alloc::format!("{}, 3. {}", DAYS[1][d as usize], MONTHS[1][m as usize - 1])); } }
        }
        assert_eq!((long_clock(&l("de"), ""), long_clock(&l("de"), "no  clock")), (None, None));
    }

    #[test]
    fn what_is_latin_stays_in_one_piece() {
        let l = |tag: &str| crate::find(tag).unwrap();
        assert_eq!(fill(&l("he"), "{} פנויים מתוך {}", ["30.6 MiB", "32"]), "\u{200F}\u{200E}30.6 MiB\u{200E} פנויים מתוך 32");
        assert_eq!(fill(&l("ar"), "شغّل `pkg check` {}", ["הנה"]), "\u{200F}شغّل \u{200E}`pkg check`\u{200E} הנה");
        assert_eq!(fill(&l("ar"), "`volumes unlock {}` {}", ["usb0 <word>", ""]), "\u{200F}\u{200E}`volumes unlock usb0 <word>`\u{200E} ");
        assert_eq!(fill(&l("de"), "{} von {}, `ls`", ["30.6 MiB", "a"]), "30.6 MiB von a, `ls`");
        assert_eq!(fill(&l("he"), "3 כוננים", []), "3 כוננים");
    }

    #[test]
    fn every_word_once_in_every_language() {
        let en = crate::DEFAULT;
        for (i, row) in WORDS.iter().enumerate() {
            let n = row[0].matches("{}").count();
            assert!(row.iter().all(|w| !w.is_empty() && w.matches("{}").count() == n), "{}", row[0]);
            assert!(!WORDS[..i].iter().any(|r| r[0] == row[0]), "{} twice", row[0]);
            assert!(crate::menus::menu(&en, row[0]).is_none(), "{} is a word of the menus", row[0]);
            for c in [3, 4] { assert!(row[c].chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), "{}", row[c]); }
        }
    }
}
