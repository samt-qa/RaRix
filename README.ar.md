<div align="center">

<img src="assets/icon/icon.svg" width="96" height="96" alt="أيقونة RaRix">

# RaRix

**يفتح أرشيفات RAR وZIP و7z وTAR، وينشئ ZIP و7z. تطبيق صغير لنظام Windows بالعربية والإنجليزية.**

[![CI](https://github.com/samt-qa/RaRix/actions/workflows/ci.yml/badge.svg)](https://github.com/samt-qa/RaRix/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-8A1538.svg)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/rust-2024%20edition-B8963E.svg)](https://www.rust-lang.org)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-informational.svg)](#التثبيت)
[![Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-RaRix-8A1538.svg)](https://apps.microsoft.com/detail/9NFH3431F715?hl=ar)

[English](README.md) · **العربية**

<img src="docs/images/open-ar.png" width="820" alt="RaRix وفيه أرشيف مفتوح: ملفاته في جهة، ومجلد الاستخراج وزر الاستخراج في الجهة الأخرى">

</div>

<div dir="rtl">

## ماذا يفعل

- **يفتح** RAR وZIP و7z وTAR وGZ وBZ2 وXZ وZST، ومنها المحمية بكلمة مرور والمقسمة إلى أجزاء.
- **ينشئ** ZIP و7z بأربعة مستويات ضغط، مع تشفير AES-256 اختياري. ويمكن في 7z إخفاء أسماء الملفات أيضًا.
- **يعمل من مستكشف الملفات.** اضغط بالزر الأيمن على أرشيف لاستخراجه، أو على أي ملفات ومجلدات لضغطها في ملف ZIP واحد. تعرض نافذة صغيرة سير العمل دون تحميل التطبيق كاملًا.
- **يخبرك بما حدث لكل ملف.** الملف التالف لا يوقف البقية، وترى ما تعذر استخراجه والسبب.
- **العربية فيه لغة أولى.** واجهة من اليمين إلى اليسار، وأسماء عربية مقروءة في الأرشيفات القديمة التي تظهر رموزًا في غيره.
- **فاتح وداكن**، تبعًا لإعداد Windows أو كما تختار.
- **خاص.** لا يجمع RaRix شيئًا ولا يرسل شيئًا: اقرأ [سياسة الخصوصية](PRIVACY.md#سياسة-الخصوصية).

<table>
  <tr>
    <td width="50%"><img src="docs/images/create-ar.png" alt="إنشاء أرشيف"></td>
    <td width="50%"><img src="docs/images/open-en.png" alt="الواجهة الإنجليزية، الوضع الفاتح"></td>
  </tr>
  <tr>
    <td align="center">إنشاء أرشيف</td>
    <td align="center">الواجهة الإنجليزية، الوضع الفاتح</td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/quick-ar.png" width="420" alt="النافذة الصغيرة لأوامر مستكشف الملفات">
  <br><sub>النافذة الصغيرة لأوامر مستكشف الملفات</sub>
</p>

## آمن من البداية

- لا يأخذ الملف اسمه إلا بعد التحقق من سلامته، فلا يبدو الملف التالف مكتملًا.
- يرفض الملفات التي تقود أسماؤها إلى خارج المجلد الذي اخترته.
- لا يستبدل ملفًا موجودًا إلا بموافقتك.
- عند الإلغاء يحذف ما لم يكتمل.
- تبقى علامة Windows على الملفات المستخرجة من أرشيف نُزّل من الإنترنت.

## التثبيت

**[احصل على RaRix من متجر Microsoft](<https://apps.microsoft.com/detail/9NFH3431F715?hl=ar>)** مجانًا لنظام Windows 10 أو 11 ‏(x64). يتحدّث تلقائيًا، وتظهر أوامره في Windows 11 في قائمة الزر الأيمن المختصرة. يخفي Windows ما تكتبه تطبيقات المتجر داخل `AppData`، لذلك لا تستخرج هذه النسخة ولا تضغط هناك.

### بدون المتجر

[نزّل المثبّت](https://github.com/samt-qa/RaRix/releases/latest): الملف الذي ينتهي اسمه بـ `-setup.exe`.

المثبّت غير موقّع بعد، فقد يحذرك Windows من ناشر غير معروف. إن كنت تثق بالملف فاختر «مزيد من المعلومات» ثم «التشغيل على أي حال». يُبنى المثبّت [على GitHub](.github/workflows/release.yml) من الكود المنشور هنا، ومع كل إصدار بصمة SHA-256 للتحقق منه.

يثبَّت للمستخدم الحالي دون صلاحيات المسؤول، ولا يستولي على أنواع الأرشيفات: اختر RaRix من «فتح باستخدام» أو من التطبيقات الافتراضية في Windows.

في Windows 11، وإلى أن يوقَّع المثبّت، تجد أوامره في قائمة الزر الأيمن تحت «إظهار المزيد من الخيارات». وإذا كان وضع المطوّر مفعّلًا ظهرت في القائمة المختصرة.

## البناء

تحتاج إلى Windows 10 أو 11 ‏(x64) وإصدار مستقر حديث من [Rust](https://rustup.rs) مع أدوات MSVC.

</div>

```sh
cargo install tauri-cli --version "^2" --locked   # مرة واحدة
cd app
cargo tauri build
```

<div dir="rtl">

ستجد المثبّت في `target/release/bundle/nsis`.

## الحدود

- لا ينشئ أرشيفات RAR، لأن رخصة الصيغة تمنع ذلك.
- لا يستطيع بعد إضافة ملفات إلى أرشيف موجود، ولا إنشاء أرشيف مقسم، ولا إصلاح أرشيف تالف.
- لا يفتح أنواعًا نادرة قليلة من RAR وZIP، وهي مذكورة في [القائمة](docs/library.md#formats).

## محتويات المستودع

| المجلد | ما فيه |
|---|---|
| [`app/`](app) | التطبيق: Rust و[Tauri 2](https://tauri.app)، وواجهته HTML وCSS وJavaScript |
| [`shell/`](shell) | أوامر قائمة مستكشف الملفات |
| [`src/`](src) | محرك الأرشيفات `rarchive`: مكتبة Rust مع أداة سطر أوامر ([الدليل](docs/library.md)) |
| [`tests/`](tests) | الاختبارات والأرشيفات التي تستخدمها |
| [`docs/`](docs) | [قياسات السرعة](docs/benchmarks.md) و[ملاحظات عن الصيغ](docs/research.md) |

## المساهمة

نرحب بالبلاغات والأفكار والكود، والتفاصيل في [CONTRIBUTING.md](CONTRIBUTING.md). أما الثغرات الأمنية فأبلغ عنها بشكل خاص كما يشرح [SECURITY.md](SECURITY.md).

## الرخصة

RaRix من [Samt Software Solutions](https://samt.qa)، وهو منشور برخصة [MIT](LICENSE)، ولمحرك الأرشيفات ملف رخصة MIT خاص به في [src/LICENSE](src/LICENSE)، ورخص المكتبات في [libraries.txt](app/windows/libraries.txt). ولا علاقة له بـ WinRAR أو 7-Zip.

</div>
