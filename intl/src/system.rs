//! What the system says of itself: Settings > About and Status, the backups' state, where updates come from, whose a folder is.
//! The kernel and the session layer say it in English; the desktop shows it in the language that was chosen. As in
//! [`crate::news`], `{}` stands for names, sizes and the like, which are kept.
use crate::news::fits;
use crate::words::{column, fill, word};
use alloc::string::String;

/// English, German, French, Arabic, Hebrew. The first row that fits is taken.
const TEXTS: &[[&str; 5]] = &[
    // Settings > About.
    ["Kernel", "Kernel", "Noyau", "النواة", "ליבה"],
    ["Firmware", "Firmware", "Micrologiciel", "البرنامج الثابت", "קושחה"],
    ["Processor", "Prozessor", "Processeur", "المعالج", "מעבד"],
    ["Display", "Bildschirm", "Écran", "الشاشة", "מסך"],
    ["Disk", "Laufwerk", "Disque", "القرص", "כונן"],
    ["Disk I/O", "Laufwerkszugriffe", "Accès au disque", "عمليات القرص", "גישה לכונן"],
    ["Net I/O", "Netzwerkverkehr", "Trafic réseau", "حركة الشبكة", "תעבורת רשת"],
    ["Volume", "Volume", "Volume", "وحدة التخزين", "אמצעי אחסון"],
    ["Storage", "Speicherplatz", "Stockage", "التخزين", "אחסון"],
    ["Memory", "Arbeitsspeicher", "Mémoire", "الذاكرة", "זיכרון"],
    ["Signed in", "Angemeldet", "Session de", "المستخدم الحالي", "מחובר כעת"],
    ["Accounts", "Konten", "Comptes", "الحسابات", "חשבונות"],
    ["Uptime", "Läuft seit", "En marche depuis", "مدة التشغيل", "זמן פעולה"],
    ["UEFI (boot services exited)", "UEFI (Startdienste beendet)", "UEFI (services de démarrage terminés)", "UEFI (انتهت خدمات الإقلاع)", "UEFI (שירותי האתחול הסתיימו)"],
    ["{} read in {} requests, {} written in {} requests since boot", "{} in {} Aufträgen gelesen, {} in {} geschrieben", "{} lus en {} requêtes, {} écrits en {}", "قُرئ {} في {} طلبًا، وكُتب {} في {}", "נקראו {} ב־{} בקשות, נכתבו {} ב־{}"],
    ["{} packets received, {} sent", "{} Pakete empfangen, {} gesendet", "{} paquets reçus, {} envoyés", "استُقبلت {} حزمة، وأُرسلت {}", "התקבלו {} מנות, נשלחו {}"],
    ["no network", "kein Netzwerk", "pas de réseau", "لا توجد شبكة", "אין רשת"],
    ["{} PCI, {} USB, no network", "{} PCI, {} USB, kein Netzwerk", "{} PCI, {} USB, pas de réseau", "{} PCI، ‏{} USB، لا توجد شبكة", "{} PCI, ‏{} USB, אין רשת"],
    ["{} PCI, {} USB, {} no lease", "{} PCI, {} USB, {} ohne Adresse", "{} PCI, {} USB, {} sans adresse", "{} PCI، ‏{} USB، ‏{} بلا عنوان", "{} PCI, ‏{} USB, ‏{} ללא כתובת"],
    ["{}, mount #{}", "{}, {}-mal eingehängt", "{}, monté {} fois", "{}، مرات الوصل: {}", "{}, חובר {} פעמים"],
    ["{} heap in use, {} usable", "{} vom Kernel belegt, {} nutzbar", "{} pris par le noyau, {} utilisables", "تستخدم النواة {}، والمتاح {}", "{} בשימוש הליבה, {} זמינים"],
    ["{} on this machine, 1 admin", "{} auf diesem Computer, davon 1 Administrator", "{} sur cet ordinateur, dont 1 administrateur", "{} على هذا الحاسوب، منها مسؤول واحد", "{} במחשב הזה, מהם מנהל אחד"],
    // Settings > Status: what it is about, how it is, and what to do.
    ["no answer from the network service", "keine Antwort vom Netzwerkdienst", "pas de réponse du service réseau", "لا رد من خدمة الشبكة", "אין תשובה משירות הרשת"],
    ["Run `services` in Terminal to see whether netd is running", "`services` im Terminal zeigt, ob netd läuft", "`services` dans le Terminal montre si netd fonctionne", "يعرض `services` في الطرفية ما إذا كان netd يعمل", "‏`services` במסוף מראה אם netd פועל"],
    ["no network adapter", "kein Netzwerkadapter", "pas de carte réseau", "لا يوجد محول شبكة", "אין מתאם רשת"],
    ["Connect a supported Ethernet adapter (see `drivers`)", "Schließen Sie einen unterstützten Ethernet-Adapter an (siehe `drivers`)", "Branchez une carte Ethernet prise en charge (voir `drivers`)", "وصّل محول Ethernet مدعومًا (انظر `drivers`)", "יש לחבר מתאם Ethernet נתמך (ראו `drivers`)"],
    ["cable unplugged or link down", "Kabel getrennt oder keine Verbindung", "câble débranché ou liaison coupée", "الكابل مفصول أو الاتصال مقطوع", "הכבל מנותק או שאין קישור"],
    ["Check the cable and the switch port; the address comes back by itself", "Prüfen Sie Kabel und Anschluss; die Adresse kommt von selbst wieder", "Vérifiez le câble et la prise ; l’adresse revient d’elle-même", "افحص الكابل والمنفذ؛ يعود العنوان تلقائيًا", "יש לבדוק את הכבל ואת השקע; הכתובת חוזרת מעצמה"],
    ["connected, but no address (DHCP failed)", "verbunden, aber ohne Adresse (DHCP fehlgeschlagen)", "connecté, mais sans adresse (échec de DHCP)", "متصل، لكن بلا عنوان (فشل DHCP)", "מחובר, אך ללא כתובת (DHCP נכשל)"],
    ["Check the router's DHCP service, then run `net` again", "Prüfen Sie den DHCP-Dienst des Routers, dann erneut `net`", "Vérifiez le service DHCP du routeur, puis relancez `net`", "افحص خدمة DHCP في الموجّه ثم شغّل `net` مجددًا", "יש לבדוק את שירות ה־DHCP בנתב ואז להריץ שוב `net`"],
    ["connected, address {}", "verbunden, Adresse {}", "connecté, adresse {}", "متصل، العنوان {}", "מחובר, כתובת {}"],
    ["Run `net` in Terminal for details", "Einzelheiten zeigt `net` im Terminal", "`net` dans le Terminal donne les détails", "يعرض `net` في الطرفية التفاصيل", "‏`net` במסוף מציג פרטים"],
    ["{} damaged file(s); {} free of {} ({}%)", "Beschädigte Dateien: {}; {} von {} frei ({} %)", "Fichiers endommagés : {} ; {} libres sur {} ({} %)", "ملفات تالفة: {}؛ المتاح {} من {} ({}٪)", "קבצים פגומים: {}; {} פנויים מתוך {} ({}%)"],
    ["{} free of {} ({}%)", "{} von {} frei ({} %)", "{} libres sur {} ({} %)", "المتاح {} من {} ({}٪)", "{} פנויים מתוך {} ({}%)"],
    ["{} free of {}", "{} von {} frei", "{} libres sur {}", "المتاح {} من {}", "{} פנויים מתוך {}"],
    ["`check files` (admin) names them; a backup may have them as they were", "`check files` (Administrator) nennt sie; eine Sicherung hat sie vielleicht unversehrt", "`check files` (administrateur) les nomme ; une sauvegarde les a peut-être intacts", "يسمّيها `check files` (للمسؤول)؛ وقد توجد سليمة في نسخة احتياطية", "‏`check files` (מנהל) מציג את שמותיהם; ייתכן שהם שלמים בגיבוי"],
    ["Almost full: delete or move large files (`tree` shows sizes), then empty Trash", "Fast voll: große Dateien löschen oder verschieben (`tree` zeigt Größen), dann Papierkorb leeren", "Presque plein : supprimez ou déplacez de gros fichiers (`tree` montre les tailles), puis videz la corbeille", "شبه ممتلئ: احذف الملفات الكبيرة أو انقلها (يعرض `tree` الأحجام) ثم أفرغ سلة المهملات", "כמעט מלא: יש למחוק או להעביר קבצים גדולים (`tree` מציג גדלים) ולרוקן את האשפה"],
    ["Getting full: remove files you no longer need", "Wird voll: löschen Sie, was Sie nicht mehr brauchen", "Bientôt plein : supprimez ce qui ne sert plus", "يوشك على الامتلاء: احذف ما لم تعد تحتاجه", "מתמלא: כדאי למחוק קבצים שאינם נחוצים"],
    ["{} installed app(s) up to date", "Installierte Apps auf dem neuesten Stand: {}", "Apps installées et à jour : {}", "التطبيقات المثبّتة والمحدّثة: {}", "יישומים מותקנים ומעודכנים: {}"],
    ["{} update(s) ready: {}", "Updates bereit ({}): {}", "Mises à jour prêtes ({}) : {}", "تحديثات جاهزة ({}): {}", "עדכונים מוכנים ({}): {}"],
    ["Open Software and choose Update, or run `pkg update`", "In Software auf „Aktualisieren“ klicken oder `pkg update` ausführen", "Ouvrez Logiciels et choisissez Mettre à jour, ou lancez `pkg update`", "افتح البرامج واختر تحديث، أو شغّل `pkg update`", "יש לפתוח את תוכנה ולבחור עדכון, או להריץ `pkg update`"],
    ["Run `pkg check` to have the server asked again", "`pkg check` fragt den Server erneut", "`pkg check` interroge de nouveau le serveur", "يسأل `pkg check` الخادم مرة أخرى", "‏`pkg check` שואל שוב את השרת"],
    ["Updates", "Updates", "Mises à jour", "التحديثات", "עדכונים"],
    ["Backup", "Datensicherung", "Sauvegarde", "النسخ الاحتياطي", "גיבוי"],
    ["not set up", "nicht eingerichtet", "non configurée", "غير مُعدّ", "לא הוגדר"],
    ["Connect a disk and turn them on in Backups (admin)", "Laufwerk anschließen und unter Datensicherung einschalten (Administrator)", "Branchez un disque et activez-les dans Sauvegardes (administrateur)", "وصّل قرصًا وشغّلها في النسخ الاحتياطية (للمسؤول)", "יש לחבר כונן ולהפעיל אותם בגיבויים (מנהל)"],
    ["backup disk not connected; never ran", "Laufwerk nicht angeschlossen; noch nie gelaufen", "disque non branché ; aucune sauvegarde faite", "قرص النسخ غير موصول؛ لم يعمل بعد", "כונן הגיבוי אינו מחובר; עוד לא פעל"],
    ["backup disk not connected; last ran {}", "Laufwerk nicht angeschlossen; zuletzt {}", "disque non branché ; dernière fois {}", "قرص النسخ غير موصول؛ آخر مرة {}", "כונן הגיבוי אינו מחובר; לאחרונה {}"],
    ["Connect the backup disk; the next backup runs by itself", "Schließen Sie das Laufwerk an; die nächste Sicherung läuft von selbst", "Branchez le disque ; la prochaine sauvegarde se fait d’elle-même", "وصّل قرص النسخ؛ تعمل النسخة التالية تلقائيًا", "יש לחבר את כונן הגיבוי; הגיבוי הבא יפעל מעצמו"],
    ["waiting for the admin to sign in; never ran", "wartet auf die Anmeldung des Administrators; noch nie gelaufen", "attend la connexion de l’administrateur ; aucune sauvegarde faite", "ينتظر دخول المسؤول؛ لم يعمل بعد", "ממתין לכניסת המנהל; עוד לא פעל"],
    ["waiting for the admin to sign in; last ran {}", "wartet auf die Anmeldung des Administrators; zuletzt {}", "attend la connexion de l’administrateur ; dernière fois {}", "ينتظر دخول المسؤول؛ آخر مرة {}", "ממתין לכניסת המנהל; לאחרונה {}"],
    ["Sign in as the admin once to open the backup key", "Melden Sie sich einmal als Administrator an, um den Schlüssel zu öffnen", "Connectez-vous une fois en administrateur pour ouvrir la clé", "سجّل الدخول مرة كمسؤول لفتح مفتاح النسخ", "יש להיכנס פעם אחת כמנהל כדי לפתוח את מפתח הגיבוי"],
    ["overdue; last ran {}", "überfällig; zuletzt {}", "en retard ; dernière fois {}", "متأخر؛ آخر مرة {}", "באיחור; לאחרונה {}"],
    ["Back up now in Backups: it says what is in the way", "Unter Datensicherung jetzt sichern: dort steht, woran es liegt", "Lancez une sauvegarde dans Sauvegardes : elle dit ce qui bloque", "انسخ الآن من النسخ الاحتياطية: يظهر هناك سبب التعذّر", "יש לגבות עכשיו בגיבויים: שם כתוב מה מפריע"],
    ["every {} min; never ran", "alle {} min; noch nie gelaufen", "toutes les {} min ; aucune sauvegarde faite", "كل {} دقيقة؛ لم يعمل بعد", "כל {} דקות; עוד לא פעל"],
    ["every {} min; last ran {}", "alle {} min; zuletzt {}", "toutes les {} min ; dernière fois {}", "كل {} دقيقة؛ آخر مرة {}", "כל {} דקות; לאחרונה {}"],
    // Settings > Backups.
    ["backup {}: {} files ({} new, {} unchanged), {} written", "Sicherung {}: {} Dateien ({} neu, {} unverändert), {} geschrieben", "sauvegarde {} : {} fichiers ({} nouveaux, {} inchangés), {} écrits", "النسخة {}: {} ملفات ({} جديدة، {} دون تغيير)، كُتب {}", "גיבוי {}: {} קבצים ({} חדשים, {} ללא שינוי), נכתבו {}"],
    ["{} locked file(s) kept at their last version, {} not yet backed up", "von gesperrten Dateien blieb die letzte Fassung: {}, noch nicht gesichert: {}", "fichiers verrouillés gardés dans leur dernière version : {}, pas encore sauvegardés : {}", "ملفات مقفلة بقيت على آخر نسخة: {}، ولم تُنسخ بعد: {}", "קבצים נעולים שנשמרו בגרסתם האחרונה: {}, שעוד לא גובו: {}"],
    ["{} unreadable", "nicht lesbar: {}", "illisibles : {}", "تعذّرت قراءة: {}", "לא קריאים: {}"],
    ["the disk was full: the {} oldest snapshot(s) removed", "das Laufwerk war voll, älteste Sicherungen entfernt: {}", "le disque était plein, plus anciennes sauvegardes supprimées : {}", "كان القرص ممتلئًا، وأُزيلت أقدم النسخ: {}", "הכונן היה מלא, הגיבויים הישנים ביותר שהוסרו: {}"],
    ["thinned {} old snapshot(s), {} object(s)", "alte Sicherungen ausgedünnt: {}, Objekte: {}", "anciennes sauvegardes éclaircies : {}, objets : {}", "خُفّفت نسخ قديمة: {}، وعناصر: {}", "גיבויים ישנים שדוללו: {}, עצמים: {}"],
    ["{} file(s) from snapshot {} ({}) restored to {}", "{} Datei(en) aus Sicherung {} ({}) wiederhergestellt nach {}", "{} fichier(s) de la sauvegarde {} ({}) restaurés dans {}", "استُعيدت {} ملفات من النسخة {} ({}) إلى {}", "{} קבצים מגיבוי {} ({}) שוחזרו אל {}"],
    ["the disk is full: there may be up to {} to store, and older backups do not take up as much", "das Laufwerk ist voll: bis zu {} sind zu speichern, so viel belegen ältere Sicherungen nicht", "le disque est plein : il peut y avoir jusqu’à {} à écrire, et les anciennes sauvegardes n’en occupent pas autant", "القرص ممتلئ: قد يلزم حفظ ما يصل إلى {}، والنسخ الأقدم لا تشغل هذا القدر", "הכונן מלא: ייתכן שיש לשמור עד {}, והגיבויים הישנים אינם תופסים כל כך הרבה"],
    ["the backup disk was taken out", "das Laufwerk für Sicherungen wurde entfernt", "le disque de sauvegarde a été retiré", "أُخرج قرص النسخ", "כונן הגיבוי הוצא"],
    ["a backup is being made already", "es läuft schon eine Sicherung", "une sauvegarde est déjà en cours", "هناك نسخ قيد العمل", "גיבוי כבר פועל"],
    ["that disk already holds this machine's backups under another passphrase", "Auf diesem Laufwerk sind schon Sicherungen dieses Computers mit einer anderen Passphrase", "Ce disque contient déjà des sauvegardes de cet ordinateur, avec une autre phrase secrète", "يحتوي هذا القرص على نسخ لهذا الحاسوب بعبارة مرور أخرى", "בכונן הזה כבר יש גיבויים של המחשב הזה עם ביטוי סיסמה אחר"],
    ["{} is locked by process {}", "{} wird vom Prozess {} festgehalten", "{} est retenu par le processus {}", "{} محجوز من العملية {}", "{} תפוס בידי תהליך {}"],
    ["backups were set up anew or turned off", "Sicherungen wurden neu eingerichtet oder ausgeschaltet", "les sauvegardes ont été reconfigurées ou désactivées", "أُعيد إعداد النسخ أو أُوقف", "הגיבויים הוגדרו מחדש או כובו"],
    ["the backup key is closed until the admin signs in", "Der Schlüssel ist geschlossen, bis der Administrator sich anmeldet", "La clé des sauvegardes est fermée jusqu’à la connexion de l’administrateur", "مفتاح النسخ مغلق حتى يدخل المسؤول", "מפתח הגיבוי סגור עד לכניסת המנהל"],
    ["the backup disk is not connected", "Das Laufwerk für Sicherungen ist nicht angeschlossen", "Le disque de sauvegarde n’est pas branché", "قرص النسخ غير موصول", "כונן הגיבוי אינו מחובר"],
    // Where updates come from.
    ["the update service is not running", "der Update-Dienst läuft nicht", "le service de mise à jour est arrêté", "خدمة التحديث لا تعمل", "שירות העדכונים אינו פועל"],
    ["waits for the network", "wartet auf das Netzwerk", "attend le réseau", "ينتظر الشبكة", "ממתין לרשת"],
    ["not asked yet", "noch nicht gefragt", "pas encore interrogé", "لم يُسأل بعد", "עוד לא נשאל"],
    ["asked just now", "gerade eben gefragt", "interrogé à l’instant", "سُئل الآن", "נשאל כעת"],
    ["asked {} min ago", "vor {} min gefragt", "interrogé il y a {} min", "سُئل قبل {} دقيقة", "נשאל לפני {} דקות"],
    ["asked {} hours ago", "vor {} Stunden gefragt", "interrogé il y a {} heures", "سُئل قبل {} ساعات", "נשאל לפני {} שעות"],
    ["asked {} days ago", "vor {} Tagen gefragt", "interrogé il y a {} jours", "سُئل قبل {} أيام", "נשאל לפני {} ימים"],
    // What a printer is and does.
    ["printing", "druckt", "imprime", "تطبع", "מדפיסה"],
    ["in an unknown state", "in unbekanntem Zustand", "état inconnu", "حالتها غير معروفة", "במצב לא ידוע"],
    ["accepting jobs", "nimmt Aufträge an", "accepte des travaux", "تقبل المهام", "מקבלת עבודות"],
    ["not accepting jobs", "nimmt keine Aufträge an", "n’accepte pas de travaux", "لا تقبل المهام", "אינה מקבלת עבודות"],
    ["reads {}", "liest {}", "lit {}", "تقرأ {}", "קוראת {}"],
    ["both sides", "beidseitig", "recto verso", "على الوجهين", "דו־צדדי"],
    ["colour", "Farbe", "couleur", "ألوان", "צבע"],
    // Files: how much room there is, and whose a folder is.
    ["{} free on {}", "{} frei auf {}", "{} libres sur {}", "المتاح {} على {}", "{} פנויים ב־{}"],
    ["Public  ·  readable by everyone", "Öffentlich  ·  für alle lesbar", "Public  ·  lisible par tous", "عام  ·  يقرؤه الجميع", "ציבורי  ·  קריא לכולם"],
    ["System  ·  read-only", "System  ·  nur lesbar", "Système  ·  lecture seule", "النظام  ·  للقراءة فقط", "מערכת  ·  לקריאה בלבד"],
    ["Public  ·  {} disk, read-only", "Öffentlich  ·  {}-Laufwerk, nur lesbar", "Public  ·  disque {}, lecture seule", "عام  ·  قرص {}، للقراءة فقط", "ציבורי  ·  כונן {}, לקריאה בלבד"],
    ["Public  ·  {} disk", "Öffentlich  ·  {}-Laufwerk", "Public  ·  disque {}", "عام  ·  قرص {}", "ציבורי  ·  כונן {}"],
    ["Private to {}  ·  {} disk, read-only", "Nur für {}  ·  {}-Laufwerk, nur lesbar", "Réservé à {}  ·  disque {}, lecture seule", "خاص بـ {}  ·  قرص {}، للقراءة فقط", "פרטי: {}  ·  כונן {}, לקריאה בלבד"],
    ["Private to {}  ·  {} disk", "Nur für {}  ·  {}-Laufwerk", "Réservé à {}  ·  disque {}", "خاص بـ {}  ·  قرص {}", "פרטי: {}  ·  כונן {}"],
    ["Empty", "Leer", "Vide", "فارغ", "ריקה"],
    ["Private to {}", "Nur für {}", "Réservé à {}", "خاص بـ {}", "פרטי: {}"],
    // Signing in and setting up.
    ["This closes what {} has open. Enter your PIN again to go on.", "Das schließt, was {} offen hat. PIN noch einmal eingeben, um fortzufahren.", "Cela ferme ce que {} a ouvert. Ressaisissez votre code PIN pour continuer.", "سيؤدي هذا إلى إغلاق ما فتحه {}. أدخل رمز PIN مرة أخرى للمتابعة.", "פעולה זו תסגור את מה שפתוח אצל {}. יש להזין שוב את ה־PIN כדי להמשיך."],
    ["This closes what {} has open. Enter your password again to go on.", "Das schließt, was {} offen hat. Passwort noch einmal eingeben, um fortzufahren.", "Cela ferme ce que {} a ouvert. Ressaisissez votre mot de passe pour continuer.", "سيؤدي هذا إلى إغلاق ما فتحه {}. أدخل كلمة المرور مرة أخرى للمتابعة.", "הפעולה תסגור את מה ש-{} פתח. יש להזין שוב את הסיסמה כדי להמשיך."],
    ["wrong password; paused for {} s", "falsches Passwort; Pause von {} s", "mot de passe incorrect ; pause de {} s", "كلمة المرور خاطئة؛ توقف لمدة {} ث", "סיסמה שגויה; השהיה של {} שניות"],
    ["wrong password", "falsches Passwort", "mot de passe incorrect", "كلمة المرور خاطئة", "סיסמה שגויה"],
    ["wrong PIN; paused for {} s", "falsche PIN; Pause von {} s", "code PIN incorrect ; pause de {} s", "رمز PIN خاطئ؛ توقف لمدة {} ث", "‏PIN שגוי; השהיה של {} שניות"],
    ["wrong PIN", "falsche PIN", "code PIN incorrect", "رمز PIN خاطئ", "‏PIN שגוי"],
    ["Too many attempts; try again in {} s", "Zu viele Versuche; in {} s geht es weiter", "Trop d’essais ; réessayez dans {} s", "محاولات كثيرة؛ حاول مجددًا بعد {} ث", "יותר מדי ניסיונות; אפשר לנסות שוב בעוד {} שניות"],
    ["Incorrect setup code; paused for {} s", "Falscher Einrichtungscode; Pause von {} s", "Code de configuration incorrect ; pause de {} s", "رمز الإعداد خاطئ؛ توقف لمدة {} ث", "קוד ההגדרה שגוי; השהיה של {} שניות"],
    ["Incorrect setup code", "Falscher Einrichtungscode", "Code de configuration incorrect", "رمز الإعداد خاطئ", "קוד ההגדרה שגוי"],
    ["Incorrect recovery code; paused for {} s", "Falscher Wiederherstellungscode; Pause von {} s", "Code de récupération incorrect ; pause de {} s", "رمز الاسترداد خاطئ؛ توقف لمدة {} ث", "קוד השחזור שגוי; השהיה של {} שניות"],
    ["Incorrect recovery code", "Falscher Wiederherstellungscode", "Code de récupération incorrect", "رمز الاسترداد خاطئ", "קוד השחזור שגוי"],
    ["Setup code reset is not available", "Der Einrichtungscode lässt sich nicht ersetzen", "Le code de configuration ne peut pas être remplacé", "لا يمكن استبدال رمز الإعداد", "לא ניתן להחליף את קוד ההגדרה"],
    ["Administrator enrollment is not available", "Ein Administrator lässt sich nicht anlegen", "Impossible de créer un administrateur", "لا يمكن إنشاء مسؤول", "לא ניתן ליצור מנהל"],
    ["Use a different password of 15 to 64 printable characters", "Nehmen Sie ein anderes Passwort mit 15 bis 64 druckbaren Zeichen", "Choisissez un autre mot de passe de 15 à 64 caractères imprimables", "استخدم كلمة مرور أخرى من 15 إلى 64 حرفًا قابلًا للطباعة", "יש לבחור סיסמה אחרת בת 15 עד 64 תווים שניתנים להדפסה"],
    ["Passwords do not match", "Die Passwörter sind nicht gleich", "Les mots de passe diffèrent", "كلمتا المرور غير متطابقتين", "הסיסמאות אינן זהות"],
    ["no such account", "dieses Konto gibt es nicht", "ce compte n’existe pas", "لا يوجد هذا الحساب", "אין חשבון כזה"],
    // Files, and why something was not done with one.
    ["device error", "Fehler des Laufwerks", "erreur du disque", "خطأ في الجهاز", "שגיאת התקן"],
    ["damaged: it is not what was written there", "beschädigt: Es ist nicht, was geschrieben wurde", "endommagé : ce n’est pas ce qui y a été écrit", "تالف: ليس ما كُتب هناك", "פגום: זה אינו מה שנכתב שם"],
    ["no such file or folder", "Datei oder Ordner nicht vorhanden", "fichier ou dossier introuvable", "لا يوجد ملف أو مجلد كهذا", "אין קובץ או תיקייה כאלה"],
    ["already exists", "gibt es schon", "existe déjà", "موجود بالفعل", "כבר קיים"],
    ["not a folder", "kein Ordner", "ce n’est pas un dossier", "ليس مجلدًا", "זו אינה תיקייה"],
    ["is a folder", "ist ein Ordner", "c’est un dossier", "هذا مجلد", "זו תיקייה"],
    ["folder is not empty", "der Ordner ist nicht leer", "le dossier n’est pas vide", "المجلد ليس فارغًا", "התיקייה אינה ריקה"],
    ["volume is full", "das Volume ist voll", "le volume est plein", "وحدة التخزين ممتلئة", "אמצעי האחסון מלא"],
    ["access denied by sphere", "kein Zugriff: Es ist für jemand anderen", "accès refusé : c’est réservé à une autre personne", "الوصول مرفوض: يخص شخصًا آخر", "הגישה נדחתה: זה שייך למישהו אחר"],
    ["invalid name", "ungültiger Name", "nom non valide", "اسم غير صالح", "שם לא תקין"],
    ["file too large", "die Datei ist zu groß", "le fichier est trop grand", "الملف كبير جدًا", "הקובץ גדול מדי"],
    ["cannot move a folder into itself", "ein Ordner kann nicht in sich selbst liegen", "un dossier ne peut pas aller en lui-même", "لا يمكن نقل مجلد إلى داخله", "אי אפשר להעביר תיקייה לתוך עצמה"],
    ["encrypted and locked: its owner must sign in (or unlock) first", "verschlüsselt: Der Besitzer muss sich zuerst anmelden", "chiffré : son propriétaire doit d’abord se connecter", "مشفّر ومقفل: على مالكه تسجيل الدخول أولًا", "מוצפן ונעול: על בעליו להיכנס תחילה"],
    ["the volume is mounted read-only", "das Volume ist nur lesbar", "le volume est en lecture seule", "وحدة التخزين للقراءة فقط", "אמצעי האחסון לקריאה בלבד"],
    ["not supported on this file system", "geht auf diesem Dateisystem nicht", "impossible sur ce système de fichiers", "غير مدعوم في نظام الملفات هذا", "אינו נתמך במערכת הקבצים הזאת"],
    ["the owner's disk quota is used up", "der Platz des Besitzers ist aufgebraucht", "le quota du propriétaire est épuisé", "استُهلكت حصة المالك من القرص", "מכסת הכונן של הבעלים נוצלה"],
    ["not enough memory for it now", "dafür ist gerade nicht genug Speicher frei", "pas assez de mémoire pour l’instant", "لا توجد ذاكرة كافية الآن", "אין כרגע מספיק זיכרון"],
    ["it is not a text", "das ist kein Text", "ce n’est pas un texte", "ليس نصًا", "זה אינו טקסט"],
    ["above your clearance", "über Ihrer Vertraulichkeitsstufe", "au-dessus de votre habilitation", "أعلى من مستوى تصريحك", "מעל רמת ההרשאה שלך"],
    // Why a picture cannot be shown (`pictures`, `mediad`).
    ["not a picture that can be shown", "das ist kein Bild, das gezeigt werden kann", "ce n’est pas une image affichable", "ليست صورة يمكن عرضها", "זו אינה תמונה שניתן להציג"],
    ["the file is damaged", "die Datei ist beschädigt", "le fichier est endommagé", "الملف تالف", "הקובץ פגום"],
    ["the picture is too large", "das Bild ist zu groß", "l’image est trop grande", "الصورة كبيرة جدًا", "התמונה גדולה מדי"],
    ["the file is too large", "die Datei ist zu groß", "le fichier est trop volumineux", "الملف كبير جدًا", "הקובץ גדול מדי"],
    ["the file can no longer be read", "die Datei kann nicht mehr gelesen werden", "le fichier ne peut plus être lu", "لم يعد من الممكن قراءة الملف", "לא ניתן עוד לקרוא את הקובץ"],
    ["a kind of BMP that is not read (an old one)", "diese Art BMP wird nicht gelesen (eine alte)", "ce type de BMP n’est pas lu (ancien)", "هذا النوع من BMP لا يُقرأ (قديم)", "סוג זה של BMP אינו נקרא (ישן)"],
    ["a kind of BMP that is not read (packed)", "diese Art BMP wird nicht gelesen (gepackt)", "ce type de BMP n’est pas lu (compressé)", "هذا النوع من BMP لا يُقرأ (مضغوط)", "סוג זה של BMP אינו נקרא (דחוס)"],
    ["a kind of JPEG that is not read (arithmetic codes)", "diese Art JPEG wird nicht gelesen (arithmetische Codes)", "ce type de JPEG n’est pas lu (codage arithmétique)", "هذا النوع من JPEG لا يُقرأ (ترميز حسابي)", "סוג זה של JPEG אינו נקרא (קידוד אריתמטי)"],
    ["a kind of JPEG that is not read (its colours)", "diese Art JPEG wird nicht gelesen (seine Farben)", "ce type de JPEG n’est pas lu (ses couleurs)", "هذا النوع من JPEG لا يُقرأ (ألوانه)", "סוג זה של JPEG אינו נקרא (הצבעים שלו)"],
    ["a kind of JPEG that is not read (lossless)", "diese Art JPEG wird nicht gelesen (verlustfrei)", "ce type de JPEG n’est pas lu (sans perte)", "هذا النوع من JPEG لا يُقرأ (بلا فقد)", "סוג זה של JPEG אינו נקרא (ללא אובדן)"],
    ["a kind of JPEG that is not read (more than 8 bits)", "diese Art JPEG wird nicht gelesen (mehr als 8 Bit)", "ce type de JPEG n’est pas lu (plus de 8 bits)", "هذا النوع من JPEG لا يُقرأ (أكثر من 8 بت)", "סוג זה של JPEG אינו נקרא (יותר מ־8 סיביות)"],
    ["a kind of JPEG that is not read (no height)", "diese Art JPEG wird nicht gelesen (ohne Höhe)", "ce type de JPEG n’est pas lu (sans hauteur)", "هذا النوع من JPEG لا يُقرأ (بلا ارتفاع)", "סוג זה של JPEG אינו נקרא (ללא גובה)"],
    ["it is larger than {} MiB", "es ist größer als {} MiB", "plus de {} Mio", "أكبر من {} MiB", "גדול מ־{} MiB"],
    ["it cannot be read", "es kann nicht gelesen werden", "impossible à lire", "لا يمكن قراءته", "לא ניתן לקרוא אותו"],
    ["it came incomplete", "es kam unvollständig an", "arrivée incomplète", "وصلت غير مكتملة", "הגיעה חלקית"],
    ["there is no room for it", "dafür ist nicht genug Speicher frei", "pas assez de mémoire", "لا توجد مساحة لها", "אין לה מקום בזיכרון"],
    ["the media decoder is not installed", "der Mediendecoder ist nicht installiert", "le décodeur multimédia n’est pas installé", "وحدة فك ترميز الوسائط غير مثبتة", "מפענח המדיה אינו מותקן"],
    // Apps, settings, the network.
    ["Wi-Fi is not available", "WLAN ist nicht verfügbar", "Le Wi-Fi n’est pas disponible", "واي فاي غير متاح", "‏Wi-Fi אינו זמין"],
    ["Connected to '{}' ({}), channel {}, {} dBm", "Verbunden mit „{}“ ({}), Kanal {}, {} dBm", "Connecté à « {} » ({}), canal {}, {} dBm", "متصل بـ «{}» ({})، القناة {}، {} dBm", "מחובר אל „{}” ({}), ערוץ {}, {} dBm"],
    ["Not connected", "Nicht verbunden", "Non connecté", "غير متصل", "לא מחובר"],
    ["No network adapter", "Kein Netzwerkadapter", "Aucune carte réseau", "لا يوجد محول شبكة", "אין מתאם רשת"],
    ["installed {}", "installiert: {}", "installé : {}", "تم تثبيت {}", "הותקן {}"],
    ["{} is already installed", "{} ist schon installiert", "{} est déjà installé", "‏{} مثبّت بالفعل", "{} כבר מותקן"],
    ["{} is not available", "{} ist nicht verfügbar", "{} n’est pas disponible", "‏{} غير متاح", "{} אינו זמין"],
    ["{} is part of the system and is renewed with it", "{} gehört zum System und wird mit ihm erneuert", "{} fait partie du système et se renouvelle avec lui", "‏{} جزء من النظام ويتجدد معه", "{} הוא חלק מהמערכת ומתחדש איתה"],
    ["{} is part of the system", "{} gehört zum System", "{} fait partie du système", "‏{} جزء من النظام", "{} הוא חלק מהמערכת"],
    ["{} is needed by {}", "{} wird gebraucht von {}", "{} est nécessaire à {}", "يحتاج إلى {}: {}", "{} נחוץ עבור {}"],
    ["removed {} and every permission given to it; its data in ~/Library was kept", "{} und alle Berechtigungen entfernt; die Daten in ~/Library bleiben", "{} et ses autorisations retirés ; ses données dans ~/Library restent", "أُزيل {} وكل أذوناته؛ وبقيت بياناته في ~/Library", "{} וכל הרשאותיו הוסרו; הנתונים ב־~/Library נשמרו"],
    ["only the admin can remove apps installed for everyone", "nur der Administrator entfernt Apps, die für alle installiert sind", "seul l’administrateur retire les apps installées pour tous", "المسؤول وحده يزيل التطبيقات المثبّتة للجميع", "רק המנהל יכול להסיר יישומים שהותקנו לכולם"],
    ["only the admin can change apps installed for everyone", "nur der Administrator ändert Apps, die für alle installiert sind", "seul l’administrateur modifie les apps installées pour tous", "المسؤول وحده يغيّر التطبيقات المثبّتة للجميع", "רק המנהל יכול לשנות יישומים שהותקנו לכולם"],
    ["only the admin can change system-wide policy", "nur der Administrator ändert Regeln für das ganze System", "seul l’administrateur modifie les règles du système", "المسؤول وحده يغيّر سياسة النظام", "רק המנהל יכול לשנות את מדיניות המערכת"],
    ["changing the system's settings needs an admin", "Einstellungen des Systems ändert ein Administrator", "seul un administrateur modifie les réglages du système", "تغيير إعدادات النظام يحتاج إلى مسؤول", "שינוי הגדרות המערכת דורש מנהל"],
    ["not a value the system can use", "diesen Wert kann das System nicht verwenden", "le système ne peut pas utiliser cette valeur", "قيمة لا يمكن للنظام استخدامها", "המערכת אינה יכולה להשתמש בערך הזה"],
    // Who is signed in: last, since other texts end like it.
    ["{} (admin)", "{} (Administrator)", "{} (administrateur)", "{} (مسؤول)", "{} (מנהל)"],
    ["{} (standard)", "{} (Standardbenutzer)", "{} (utilisateur standard)", "{} (مستخدم عادي)", "{} (משתמש רגיל)"],
];

/// `english` in the locale's language, as far as it is known here.
pub fn told(l: &crate::Locale, english: &str) -> String {
    let c = column(l);
    if c == 0 { return String::from(english); }
    TEXTS.iter().find_map(|r| Some(fill(l, r[c], fits(r[0], english)?))).or_else(|| word(l, english).map(String::from)).unwrap_or_else(|| crate::news::say(l, english))
}

/// Every text in the locale's language (for a test that the fonts can draw them).
pub fn all(l: &crate::Locale) -> impl Iterator<Item = &'static str> + use<> { let c = column(l); TEXTS.iter().map(move |r| r[c]) }

#[cfg(test)]
mod tests {
    use super::*;
    fn l(tag: &str) -> crate::Locale { *crate::LOCALES.iter().find(|l| l.tag.starts_with(tag)).unwrap() }

    #[test]
    fn every_text_has_a_place_for_what_it_names() {
        for (i, row) in TEXTS.iter().enumerate() {
            let n = row[0].matches("{}").count();
            assert!(row.iter().all(|t| !t.is_empty() && t.matches("{}").count() == n), "{}", row[0]);
            let text = row[0].replace("{}", "x1");
            assert_eq!(TEXTS.iter().position(|r| fits(r[0], &text).is_some()), Some(i), "{text}");
            // (These two mean something else on the desktop: how loud it is, and emptying the Trash.)
            assert!(["Volume", "Empty"].contains(&row[0]) || word(&l("de"), row[0]).is_none(), "{} is a word of the desktop", row[0]);
            for c in [3, 4] { assert!(row[c].chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), "{}", row[c]); }
            // What a command is called stays as it is typed.
            for cmd in row[0].split('`').skip(1).step_by(2) { assert!(row.iter().all(|t| t.contains(&alloc::format!("`{cmd}`"))), "{cmd}"); }
        }
    }

    #[test]
    fn the_system_in_another_language() {
        let de = |t: &str| told(&l("de"), t);
        assert_eq!(de("30.6 MiB free of 32.0 MiB"), "30.6 MiB von 32.0 MiB frei");
        assert_eq!(de("30.6 MiB free of 32.0 MiB (95%)"), "30.6 MiB von 32.0 MiB frei (95 %)");
        assert_eq!(de("Private to alice  ·  FAT32 disk, read-only"), "Nur für alice  ·  FAT32-Laufwerk, nur lesbar");
        assert_eq!(de("backup 2026-12-30 05:10: 14 files (2 new, 12 unchanged), 1 KiB written"), "Sicherung 2026-12-30 05:10: 14 Dateien (2 neu, 12 unverändert), 1 KiB geschrieben");
        assert_eq!(de("/public is locked by process 99"), "/public wird vom Prozess 99 festgehalten");
        assert_eq!(de("Connected to 'Home' (WPA2-Personal, CCMP), channel 6, -42 dBm"), "Verbunden mit „Home“ (WPA2-Personal, CCMP), Kanal 6, -42 dBm");
        assert_eq!(de("every 60 min; last ran 2026-12-29 03:14"), "alle 60 min; zuletzt 2026-12-29 03:14");
        // Of the desktop's words, and of the news.
        assert_eq!(told(&l("he"), "30.6 MiB free of 32.0 MiB"), "\u{200F}\u{200E}30.6 MiB\u{200E} פנויים מתוך \u{200E}32.0 MiB\u{200E}");
        assert_eq!((de("Network"), de("updates.example: no answer within 60 s")), (String::from("Netzwerk"), String::from("updates.example: keine Antwort innerhalb von 60 s")));
        assert_eq!((told(&crate::DEFAULT, "no network"), de("Something else")), (String::from("no network"), String::from("Something else")));
    }
}
