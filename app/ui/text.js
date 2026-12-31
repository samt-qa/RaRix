'use strict';
// Every word of the window, in each language. The small window (src/quick.rs) says the same things.

const num = n => n.toLocaleString('en');
const sizes = (gb, mb, kb) => n => {
  const KB = 1024, MB = KB * 1024, GB = MB * 1024;
  return n >= GB ? `${(n / GB).toFixed(2)} ${gb}` : n >= MB ? `${(n / MB).toFixed(1)} ${mb}` : `${Math.ceil(n / KB)} ${kb}`;
};
const arabic = new Intl.PluralRules('ar');

const TEXT = {
  en: {
    dir: 'ltr',
    size: sizes('GB', 'MB', 'KB'),
    files: n => n === 1 ? '1 file' : `${n ? num(n) : 'No'} files`,

    minimize: 'Minimize', maximize: 'Maximize or restore', close: 'Close', cancel: 'Cancel', ok: 'OK',
    language: 'العربية', toDark: 'Switch to dark mode', toLight: 'Switch to light mode',

    drop: 'Drop an archive here to open it',
    kinds: 'Opens RAR, ZIP, 7z, TAR and GZ files, including password-protected and split ones. Drop other files or folders to compress them.',
    choose: 'Choose a file', compose: 'Create an archive', opening: 'Opening the archive…',
    recent: 'Recently opened', clear: 'Clear list', nothing: 'Nothing yet. Archives you open will be listed here.',

    pwTitle: 'This archive is protected by a password', password: 'Password', reveal: 'Show password',
    pwEmpty: 'Enter the password first.', pwWrong: 'Wrong password. Check the keyboard language and Caps Lock.',
    pwChecking: 'Checking…', pwOpen: 'Open archive', pwGo: 'Continue',

    exists: n => n === 1 ? '1 file already exists in the folder' : `${num(n)} files already exist in the folder`,
    among: 'Including ', and: ' and ',
    keep: 'Keep the existing file', keepWhat: 'Files that already exist are not extracted',
    both: 'Keep both', bothWhat: n => `The new one is saved under a name like ${n}`,
    replace: 'Replace the existing file', replaceWhat: 'Replaced once the new one is verified. This cannot be undone',
    proceed: 'Continue extracting',

    encodings: { cp1256: 'Arabic Windows', cp720: 'Arabic DOS', cp437: 'Western DOS' }, auto: ' (automatic)',
    oldNames: 'The names in this archive use an old encoding. If they look garbled, try another one.', encoding: 'Name encoding',
    unpacked: 'Unpacked size', packed: 'Archive size', to: 'Extract to', change: 'Change',
    path: 'Path', find: 'Search the archive', contents: 'Archive contents', all: 'Select all', select: n => `Select ${n}`,
    name: 'Name', bytes: 'Size', modified: 'Modified', locked: 'Password-protected',
    notFound: q => `No file name contains “${q}”.`, emptyArchive: 'This archive is empty.', emptyFolder: 'This folder is empty.',
    extractAll: 'Extract all', extractN: n => `Extract ${TEXT.en.files(n)}`, extractPicked: 'Extract selected',

    extracting: 'Extracting', progress: 'Extraction progress', cancelling: 'Cancelling…',
    of: (n, all) => `${num(n)} of ${TEXT.en.files(all)}`,

    cancelled: 'Extraction cancelled', done: 'Extraction complete', partly: (n, all) => `Extracted ${num(n)} of ${TEXT.en.files(all)}`, none: 'No file was extracted',
    in: 'In', openFolder: 'Open folder', back: 'Back to the archive', others: n => `and ${num(n)} more`,
    stayed: n => n ? `${TEXT.en.files(n)} finished before you cancelled` : 'No file finished before you cancelled', removed: 'Unfinished files were deleted.',
    inFolder: n => n ? `${TEXT.en.files(n)} in the folder` : 'The folders were created', verified: 'Every file was verified before it was saved.',
    failed: n => `${TEXT.en.files(n)} could not be extracted`, failedDamaged: 'If you still have the source, download the archive again.',
    failedWhy: n => n === 1 ? 'The reason is given below its name.' : 'The reason is given below each name.',
    existed: n => `${TEXT.en.files(n)} left as ${n === 1 ? 'it was' : 'they were'}`, existedWhy: () => 'Already in the folder, and you chose to keep the existing files.',
    links: n => `${n === 1 ? '1 link' : `${num(n)} links`} skipped`, linksWhy: 'Links in an archive can lead outside the folder, so they are not created.',
    renamed: n => `${TEXT.en.files(n)} renamed`, renamedTaken: 'The original name is already used in the folder, or Windows does not allow it.', renamedTwice: 'The original name appears twice, or Windows does not allow it.', was: 'It was named',

    items: n => n === 1 ? '1 item' : `${num(n)} items`,
    newArchive: 'New archive', inputs: 'Files and folders', addFiles: 'Add files', addFolders: 'Add folders', remove: n => `Remove ${n}`, folder: 'Folder',
    addHint: 'Drop files and folders here, or add them with the buttons above.', saveIn: 'Save in',
    archiveName: 'Archive name', format: 'Format', zipWhat: 'Opens on any computer', sevenWhat: 'Smaller, takes longer to make',
    level: 'Compression', levels: { store: 'None', fast: 'Fast', normal: 'Normal', best: 'Best' },
    levelWhat: { store: 'Puts the files together at their full size.', fast: 'Quickest, a little bigger.', normal: 'A good balance for most files.', best: 'Smallest. Takes longer, and with 7z much more memory.' },
    optional: 'Password (optional)', repeat: 'Repeat the password', pwDiffer: 'The two passwords are not the same.',
    pwKeep: 'Keep it somewhere safe. Without it, nobody can open the archive, RaRix included.', hideNames: 'Hide the file names too',
    create: 'Create archive', noName: 'Enter a name first.',
    replaceArchive: n => `Replace ${n}?`, replaceArchiveWhat: 'An archive of this name is already in the folder. It is replaced once the new one is complete. This cannot be undone.', replaceGo: 'Replace',
    creating: 'Compressing', creatingProgress: 'Compression progress',
    made: 'Archive created', madePartly: n => `Archive created without ${TEXT.en.files(n)}`, madeNone: 'No archive was created', madeCancelled: 'Compression cancelled',
    inArchive: n => n ? `${TEXT.en.files(n)} in the archive` : 'The folders are in the archive', from: (a, b) => `${a} before, ${b} in the archive`, saved: p => `${p}% smaller`,
    noSmaller: 'Files such as photos, videos and other archives are already compressed, so they hardly get smaller.', nothingLeft: 'The unfinished archive was deleted.',
    openMade: 'Open the archive', edit: 'Back', finish: 'Done', notAdded: n => `${TEXT.en.files(n)} could not be added`, linksLeft: 'A link only points to another place, so it is not put in the archive.',
    addReasons: { denied: 'Windows does not allow reading it', unsafePath: 'It cannot be stored in an archive', exists: 'Something else of the same name is already in the archive', notFound: 'It is no longer there', inUse: 'Another program has it open' },

    errors: {
      exists: ['This name is taken', 'Something else in the folder has this name. Choose another name.'],
      badName: ['Windows does not allow this name', 'Choose a name without these characters: \\ / : * ? " < > |'],
      inUse: ['The file is in use', 'Another program has it open. Close it there, then try again.'],
      notArchive: ['This file is not an archive RaRix can open', 'RaRix opens RAR, ZIP, 7z, TAR, GZ, BZ2, XZ and ZST files. This may be another kind of file, or its download did not finish.'],
      oldFormat: ['This archive is from a very old version', 'It was made with a version of RAR from before 1996 and cannot be opened here.'],
      unsupported: ['This archive uses an unsupported feature', 'It was compressed or encrypted in a way RaRix cannot open.'],
      missingVolume: ['A part of this archive is missing', 'Put all of its parts in one folder, then open the first one.'],
      damaged: ['This archive is damaged', 'Its contents cannot be read. If you still have the source, download it again.'],
      diskFull: ['There is not enough space', 'Free some space on the disk, or choose a place on another one.'],
      denied: ['Windows does not allow access to this place', 'Choose another folder, or check the permissions of the file.'],
      privateFolder: ['Other programs would not see the files here', 'Windows hides what a Store app writes under AppData. Choose another folder.'],
      notFound: ['The file or folder is no longer there', 'It may have been moved or deleted, or its drive disconnected.'],
      other: ['This could not be completed', 'The system reported:'],
    },
    reasons: {
      damaged: 'Its data in the archive is damaged', missingVolume: 'The part of the archive that holds it is missing', unsupported: 'It was compressed or encrypted in an unsupported way',
      unsafePath: 'Its name tries to write outside the folder', denied: 'Windows does not allow writing in its place', badPassword: 'The password does not open it', needPassword: 'It needs a password',
    },
  },

  ar: {
    dir: 'rtl',
    size: sizes('غ.ب', 'م.ب', 'ك.ب'),
    // `after`: following a noun or preposition («استخراج ملفين»)
    files: (n, after) => ({ zero: 'لا ملفات', one: 'ملف واحد', two: after ? 'ملفين' : 'ملفان', few: num(n) + ' ملفات', many: num(n) + ' ملفًا', other: num(n) + ' ملف' })[arabic.select(n)],

    minimize: 'تصغير', maximize: 'تكبير أو استعادة', close: 'إغلاق', cancel: 'إلغاء', ok: 'حسنًا',
    language: 'English', toDark: 'التبديل إلى الوضع الداكن', toLight: 'التبديل إلى الوضع الفاتح',

    drop: 'أفلت الأرشيف هنا لفتحه',
    kinds: 'يفتح ملفات RAR وZIP و7z وTAR وGZ، ومنها المحمية بكلمة مرور والمقسمة إلى أجزاء. وأفلت ملفات أخرى أو مجلدات لضغطها.',
    choose: 'اختيار ملف', compose: 'إنشاء أرشيف', opening: 'جارٍ فتح الأرشيف…',
    recent: 'فتحتها مؤخرًا', clear: 'مسح القائمة', nothing: 'لا شيء بعد. ستجد هنا آخر الأرشيفات التي تفتحها.',

    pwTitle: 'هذا الأرشيف محمي بكلمة مرور', password: 'كلمة المرور', reveal: 'إظهار كلمة المرور',
    pwEmpty: 'اكتب كلمة المرور أولًا.', pwWrong: 'كلمة المرور غير صحيحة. تحقق من لغة لوحة المفاتيح وحالة الأحرف.',
    pwChecking: 'جارٍ التحقق…', pwOpen: 'فتح الأرشيف', pwGo: 'متابعة',

    exists: n => n === 1 ? 'يوجد في المجلد ملف بالاسم نفسه' : `${TEXT.ar.files(n)} في المجلد بالأسماء نفسها`,
    among: 'منها ', and: ' و',
    keep: 'إبقاء الموجود', keepWhat: 'لا يُستخرج ما له ملف موجود',
    both: 'الاحتفاظ بالاثنين', bothWhat: n => `يُحفظ الجديد باسم مثل ${n}`,
    replace: 'استبدال الموجود', replaceWhat: 'يُستبدل بعد التحقق من سلامة الجديد، ولا يمكن التراجع',
    proceed: 'متابعة الاستخراج',

    encodings: { cp1256: 'عربي Windows', cp720: 'عربي DOS', cp437: 'غربي DOS' }, auto: ' (تلقائي)',
    oldNames: 'أسماء هذا الأرشيف محفوظة بترميز قديم. إن ظهرت غير مفهومة فجرّب ترميزًا آخر.', encoding: 'ترميز الأسماء',
    unpacked: 'الحجم بعد الفك', packed: 'حجم الأرشيف', to: 'الاستخراج إلى', change: 'تغيير',
    path: 'المسار', find: 'بحث في الأرشيف', contents: 'محتويات الأرشيف', all: 'تحديد الكل', select: n => `تحديد ${n}`,
    name: 'الاسم', bytes: 'الحجم', modified: 'آخر تعديل', locked: 'محمي بكلمة مرور',
    notFound: q => `لا يوجد ملف اسمه يحتوي على «${q}».`, emptyArchive: 'هذا الأرشيف فارغ.', emptyFolder: 'هذا المجلد فارغ.',
    extractAll: 'استخراج الكل', extractN: n => `استخراج ${TEXT.ar.files(n, true)}`, extractPicked: 'استخراج المحدد',

    extracting: 'جارٍ الاستخراج', progress: 'تقدم الاستخراج', cancelling: 'جارٍ الإلغاء…',
    of: (n, all) => `${num(n)} من ${TEXT.ar.files(all, true)}`,

    cancelled: 'أُلغي الاستخراج', done: 'اكتمل الاستخراج', partly: (n, all) => `استُخرج ${num(n)} من ${TEXT.ar.files(all, true)}`, none: 'لم يُستخرج أي ملف',
    in: 'في', openFolder: 'فتح المجلد', back: 'العودة إلى الأرشيف', others: n => `و${TEXT.ar.files(n)} أخرى`,
    stayed: n => n ? `بقي ${TEXT.ar.files(n)} مما اكتمل قبل الإلغاء` : 'لم يكتمل أي ملف قبل الإلغاء', removed: 'حُذف ما لم يكتمل.',
    inFolder: n => n ? `${TEXT.ar.files(n)} في المجلد` : 'أُنشئت المجلدات', verified: 'تحققنا من سلامة كل ملف قبل حفظه.',
    failed: n => `${TEXT.ar.files(n)} لم ${n === 1 ? 'يُستخرج' : 'تُستخرج'}`, failedDamaged: 'إن كان لديك مصدر الأرشيف فنزّله من جديد.',
    failedWhy: n => n === 1 ? 'السبب مذكور تحت اسمه.' : 'السبب مذكور تحت كل اسم.',
    existed: n => `${TEXT.ar.files(n)} ${n === 1 ? 'بقي كما هو' : 'بقيت كما هي'}`, existedWhy: n => `${n === 1 ? 'كان موجودًا' : 'كانت موجودة'} في المجلد، واخترت إبقاء الموجود.`,
    links: n => `${TEXT.ar.files(n)} من نوع الاختصارات`, linksWhy: 'الروابط داخل الأرشيف قد تقود إلى خارج المجلد، لذلك لا تُنشأ.',
    renamed: n => `${TEXT.ar.files(n)} ${n === 1 ? 'باسم جديد' : 'بأسماء جديدة'}`, renamedTaken: 'الاسم الأصلي مستخدم في المجلد، أو لا يسمح به Windows.', renamedTwice: 'الاسم الأصلي مكرر، أو لا يسمح به Windows.', was: 'كان الاسم',

    items: n => ({ zero: 'لا عناصر', one: 'عنصر واحد', two: 'عنصران', few: num(n) + ' عناصر', many: num(n) + ' عنصرًا', other: num(n) + ' عنصر' })[arabic.select(n)],
    newArchive: 'أرشيف جديد', inputs: 'الملفات والمجلدات', addFiles: 'إضافة ملفات', addFolders: 'إضافة مجلدات', remove: n => `إزالة ${n}`, folder: 'مجلد',
    addHint: 'أفلت الملفات والمجلدات هنا، أو أضفها بالزرين في الأعلى.', saveIn: 'الحفظ في',
    archiveName: 'اسم الأرشيف', format: 'الصيغة', zipWhat: 'يُفتح على أي جهاز', sevenWhat: 'حجم أصغر ووقت أطول',
    level: 'الضغط', levels: { store: 'بلا ضغط', fast: 'سريع', normal: 'عادي', best: 'أفضل' },
    levelWhat: { store: 'يجمع الملفات في ملف واحد بحجمها الكامل.', fast: 'الأسرع، والحجم أكبر قليلًا.', normal: 'توازن مناسب لمعظم الملفات.', best: 'أصغر حجم. يستغرق وقتًا أطول، ومع 7z ذاكرة أكثر بكثير.' },
    optional: 'كلمة المرور (اختيارية)', repeat: 'أعد كتابة كلمة المرور', pwDiffer: 'كلمتا المرور غير متطابقتين.',
    pwKeep: 'احفظها في مكان آمن. من دونها لا يمكن لأحد فتح الأرشيف، ولا لبرنامج RaRix.', hideNames: 'إخفاء أسماء الملفات أيضًا',
    create: 'إنشاء الأرشيف', noName: 'اكتب الاسم أولًا.',
    replaceArchive: n => `استبدال ${n}؟`, replaceArchiveWhat: 'يوجد في المجلد أرشيف بهذا الاسم. يُستبدل بعد اكتمال الجديد، ولا يمكن التراجع.', replaceGo: 'استبدال',
    creating: 'جارٍ الضغط', creatingProgress: 'تقدم الضغط',
    made: 'أُنشئ الأرشيف', madePartly: n => `أُنشئ الأرشيف وينقصه ${TEXT.ar.files(n)}`, madeNone: 'لم يُنشأ أي أرشيف', madeCancelled: 'أُلغي الضغط',
    inArchive: n => n ? `${TEXT.ar.files(n)} في الأرشيف` : 'المجلدات في الأرشيف', from: (a, b) => `الحجم قبل الضغط ${a}، وفي الأرشيف ${b}`, saved: p => `أصغر بنسبة ${p}%`,
    noSmaller: 'ملفات مثل الصور والفيديو والأرشيفات مضغوطة أصلًا، فلا يكاد حجمها يصغر.', nothingLeft: 'حُذف الأرشيف الذي لم يكتمل.',
    openMade: 'فتح الأرشيف', edit: 'رجوع', finish: 'تم', notAdded: n => `${TEXT.ar.files(n)} لم ${n === 1 ? 'يُضف' : 'تُضف'}`, linksLeft: 'الرابط يشير إلى مكان آخر فقط، لذلك لا يوضع في الأرشيف.',
    addReasons: { denied: 'لا يسمح Windows بقراءته', unsafePath: 'لا يمكن حفظه في أرشيف', exists: 'يوجد في الأرشيف عنصر آخر بالاسم نفسه', notFound: 'لم يعد موجودًا', inUse: 'يستخدمه برنامج آخر' },

    errors: {
      exists: ['هذا الاسم مستخدم', 'يوجد في المجلد عنصر آخر بهذا الاسم. اختر اسمًا آخر.'],
      badName: ['لا يسمح Windows بهذا الاسم', 'اختر اسمًا بلا هذه الرموز: \\ / : * ? " < > |'],
      inUse: ['الملف قيد الاستخدام', 'يستخدمه برنامج آخر. أغلقه هناك ثم حاول من جديد.'],
      notArchive: ['هذا الملف ليس أرشيفًا يمكن فتحه', 'يفتح RaRix ملفات RAR وZIP و7z وTAR وGZ وBZ2 وXZ وZST. قد يكون الملف من نوع آخر، أو لم يكتمل تنزيله.'],
      oldFormat: ['هذا الأرشيف من إصدار قديم جدًا', 'أُنشئ بإصدار RAR من قبل عام 1996، ولا يمكن فتحه هنا.'],
      unsupported: ['يستخدم هذا الأرشيف ميزة غير مدعومة', 'ضُغط أو شُفّر بطريقة لا يفتحها RaRix.'],
      missingVolume: ['ينقص جزء من هذا الأرشيف', 'ضع كل أجزاء الأرشيف في مجلد واحد ثم افتح الجزء الأول.'],
      damaged: ['هذا الأرشيف تالف', 'لا يمكن قراءة محتوياته. إن كان لديك مصدره فنزّله من جديد.'],
      diskFull: ['لا توجد مساحة كافية', 'أفرغ مساحة على القرص، أو اختر مكانًا على قرص آخر.'],
      denied: ['لا يسمح Windows بالوصول إلى هذا المكان', 'اختر مجلدًا آخر، أو تحقق من أذونات الملف.'],
      privateFolder: ['لن ترى البرامج الأخرى الملفات هنا', 'يخفي Windows ما تكتبه تطبيقات المتجر داخل AppData. اختر مجلدًا آخر.'],
      notFound: ['لم يعد الملف أو المجلد موجودًا', 'ربما نُقل أو حُذف أو فُصل القرص الذي كان عليه.'],
      other: ['تعذر إكمال العملية', 'هذا ما أبلغ به النظام:'],
    },
    reasons: {
      damaged: 'بياناته داخل الأرشيف تالفة', missingVolume: 'ينقص جزء الأرشيف الذي يحتويه', unsupported: 'ضُغط أو شُفّر بطريقة غير مدعومة',
      unsafePath: 'يحاول اسمه الكتابة خارج مجلد الاستخراج', denied: 'لا يسمح Windows بالكتابة في مكانه', badPassword: 'كلمة المرور لا تفتحه', needPassword: 'يحتاج إلى كلمة مرور',
    },
  },
};
