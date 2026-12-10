# O'zgarishlar

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
versiyalash: [Semantik versiyalash](https://semver.org/lang/uz/).

«Chiqarilmagan» bo'limi chiqarishlar orasida tayyor bo'lgan ishlarni yig'adi.
Chiqarish — bu bo'limni `## [X.Y.Z] — SANA` deb qayta nomlash va `vX.Y.Z`
belgisini qo'yish: reliz tavsifi qaytadan yozilmaydi, **shu fayllardan**
yig'iladi (`scripts/release-notes.sh`).

O'zgarishlar jurnali uch tilda yuritiladi: `CHANGELOG.md` (inglizcha, asosiy),
`CHANGELOG_ru.md` va `CHANGELOG_uz.md` (shu fayl). Har bir o'zgarish uchala
faylni bitta commitda tuzatadi; versiya bo'limlarining sarlavhalari bir xil.

Versiya to'rt joyda e'lon qilinadi — `package.json`,
`src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` va shu yerda;
ularni `scripts/check-versions.sh` solishtiradi.

## [Chiqarilmagan]

## [0.2.0] — 2026-12-10

### Asosiysi

- **Fayllarni tashqariga va ichkariga sudrab o'tkazish mumkin.** Serverdagi fayllarni — fayl menejeriga yoki ish stoliga, fayl menejeridagi fayl va papkalarni esa to'g'ridan-to'g'ri SFTP ekraniga.
- **Faylni yuklab olmasdan ko'rish.** Serverdagi faylni ikki marta bosing — matn yoki rasm ilovaning o'zida ochiladi.
- **SFTP ekranidagi fayllar ro'yxati jadvalga aylandi.** Sana, hajm, egasi va guruh alohida ustunlarda, saralash — sarlavhani bosish bilan.
- **Mavzu yon paneldan almashtiriladi.** Qorong'i yoki yorug', sozlamalarga kirmasdan.
- **Agentga vaqtincha ishonch.** 24 soatgacha bo'lgan muddatga — 15 daqiqa, 1 soat, 4 soat yoki o'z muddatingiz — agent bitta serverda tasdiqlash oynasisiz ishlay oladi. Uni faqat siz yoqasiz; har bir ekranda qolgan vaqt va bir bosishda «To'xtatish» ko'rinib turadi. Bu ishni kuzatib turganingizda ortiqcha bosishlardan qutqaradi, lekin himoya emas: bu muddatda agent SSH foydalanuvchisiga ruxsat etilgan hamma narsani qila oladi.
- **Windows va macOS'da yuklab olingan fayllar internetdan olingan deb belgilanadi,** va tizim ishga tushirishdan oldin so'raydi.
- **Xavfsizlik tuzatishlari — yangilang.** 0.1.2 da agentning o'qiydigan buyruqlarini so'rovsiz o'tkazadigan tekshiruv serverni o'zgartiradigan buyruqlarning bir qismini ham o'tkazib yuborardi. U qat'iylashdi, agent rejalari atrofidagi yana bir necha tekshiruv ham; tafsilotlar quyida, «Xavfsizlik» bo'limida.

To'liq ro'yxat quyida.

### Qo'shildi

- **Agent uchun «vaqtincha ishonch».** Agentga bitta serverda 15 daqiqa, 1 soat, 4 soat yoki 24 soatgacha bo'lgan o'z muddatingizga tasdiqlash oynasisiz ishlashga ruxsat berish mumkin; oyna bu qaysi vaqtgacha davom etishini aytadi, 4 soatdan uzun muddatni esa ogohlantirish bilan belgilaydi. U server menyusidan («⋯» yoki qatorda o'ng tugma) yoki yon paneldan yoqiladi — hech narsa boshlanmasidan oldin server va muddat ko'rsatilgan oynada. Uni faqat inson, ilova oynasidan yoqadi: agent rejimni boshlay ham, uzaytira ham olmaydi. U faqat shu serverda amal qiladi va rejalar, yuklash va yuklab olish, fayl yozish va tuzatish, nusxalash, yangi papkalar, nomini o'zgartirish, xizmatlar bilan amallar hamda tunnellarni qamrab oladi. O'chirish vositasi bilan o'chirish har doim so'raydi. Darwaza xavfli amallar haqida ham so'rashga harakat qiladi (fayl va paketlarni o'chirish, disklar, quvvat, hisoblar, xavfsizlik devori va tarmoq, SSH kirish fayllari, SSH xizmati, yuklanganni qobiq orqali ishga tushirish, ogohlantirishli har qanday qadam), lekin tekshiruv buyruqlar matniga qaraydi va hammasini tutmaydi: agent SSH foydalanuvchisiga ruxsat etilgan hamma narsani qila oladi, shuning uchun rejimni faqat ishni kuzatib turganingizda yoqing. Fayllar ham oynasiz o'tadi: shu kompyuterdan yuklash va unga yangi fayllarni yuklab olish. Kalitlar, parollar, avtomatik ishga tushirish, qobiq, loyiha va yordamchi sozlamalari turadigan ma'lum joylar hamda ~/.local/bin va ~/bin ichidagi yangi nom haqida Darwaza so'raydi. Bu kompyuterdagi mavjud fayl faqat u yoki uning papkasi «Sozlamalar → Xavfsizlik»da ko'rsatilgan bo'lsa (odatda bo'sh) yoki agent uni shu muddatda o'zi yuklab olgan bo'lsa, so'ramasdan almashtiriladi. Darwaza'ning o'z dastur fayli shu tarzda faqat u yerda aniq yo'li bilan ko'rsatilgan bo'lsa almashtiriladi; almashtirilgani haqida Darwaza darhol va keyingi ishga tushirishda yana bir marta aytadi. «To'xtatish» allaqachon ketayotgan rejani ham keyingi qadam oldidan to'xtatadi; boshlangan uzatishlar tugaydi. Serverning o'ziga emas, boshqasiga tunnel baribir so'raydi. Server manzili, porti, foydalanuvchisi yoki agent ruxsati o'zgarsa, rejim ham tugaydi. Kompyuterning uyqu rejimi muddatni to'xtatmaydi: kompyuter muddat tugamasidan uyg'onsa, agent oynasiz davom etadi. Rejim davomida har qanday ekran tepasidagi tasma serverni, teskari sanoqni va bir bosishda «To'xtatish» tugmasini ko'rsatadi, yon panel esa o'sha sanoqni. Rejim taymer bilan, ilovadan chiqishda, kalit omborini qulflashda hamda hisobdan chiqish yoki uni almashtirishda o'zi tugaydi. Oynasiz o'tgan hamma narsa jurnalga «vaqtincha ishonch» belgisi bilan yoziladi, agentga javob esa oyna bo'lmaganini aytadi.
- **Mavzuni yon paneldan almashtirish mumkin.** Panelning pastida «Qorong'u / Yorug'» almashtirgichi paydo bo'ldi; u va «Sozlamalar»dagi tanlov doim bir xil ko'rsatadi. Uning ostidagi holat qatori («Lokal rejim · sinx…») endi sozlamalarning sinxronlash yoqiladigan «Hisob» bo'limini ochadi.
- **Serverdagi fayllarni tashqariga, fayl menejeriga sudrab olib chiqish mumkin.** SFTP ekranida serverdagi fayllarni tanlang va «Tashqariga sudrab olib chiqish»ni bosing: ilova nusxalarni tayyorlaydi va jarayonni ko‘rsatadi, so‘ng tutqich paydo bo‘ladi — uni bosib, fayl menejeriga yoki ish stoliga torting. Faqat oddiy fayllar, bir martada 100 tagacha va 2 GB gacha; ko‘proq bo‘lsa — odatdagi uzatish orqali.
- **Fayl menejeridan fayllarni SFTP ekraniga tashlash mumkin.** Fayl yoki papkalarni tizim fayl menejeridan server paneliga — chap yoki o‘ng — sudrab tashlang: ular o‘sha yerda ochiq papkaga odatdagi uzatishlar satri orqali yuklanadi. Kursor ostidagi panel ajratib ko‘rsatiladi. Ilgari bu faqat terminal yonidagi fayllar panelida ishlardi.
- **Faylni yuklab olmasdan ko'rish.** SFTP ekranida faylni ikki marta bosing yoki uni tanlab «Ko'rish»ni bosing: oyna matn yoki rasmni ko'rsatadi, ko'rsatib bo'lmaydigan fayl uchun esa uni qo'shni panelga nusxalashni taklif qiladi. Matnning dastlabki 256 KiB qismi, 4 MiB gacha PNG, JPEG, GIF, WebP va BMP rasmlar to'liq ko'rsatiladi, qolganlari ikkilik deb ataladi. Fayl turi nomiga emas, baytlariga qarab aniqlanadi; SVG manba matni sifatida ko'rsatiladi.
- **Ko'p mayda faylli papkalarni uzoq serverlarga nusxalash bir necha barobar tez.** Avval fayllar qat'iy bittadan ketardi, har bir mayda fayl esa bir necha borib-kelishga tushardi. Endi bir vaqtda to'rttagacha kichik fayl nusxalanadi; kattalari avvalgidek bittadan. Jarayon, bekor qilish, nomlar to'qnashuvi savoli va yarim nusxalangan faylni o'chirish qoidasi avvalgidek ishlaydi, xato esa to'xtagan faylni baribir nomlaydi.
- **To'xtab qolgan yuklab olish to'xtagan joydan davom etadi.** Muvaffaqiyatsiz yoki bekor qilingan yuklab olish avval o'chirilar, qayta urinish noldan boshlanardi. Endi tugallanmagan fayl Darwaza'ning yopiq papkasida saqlanadi (yuklamalar papkasida emas — u yerga fayl qo‘ya oladigan har kim uning boshini almashtirishi mumkin edi), qayta urinish undan davom etadi — lekin faqat serverdagi fayl o'zgarmagan bo'lsa (bir xil server, yo'l, hajm va o'zgartirilgan vaqt); aks holda noldan yuklanadi, shunda eski bo'lak yangi dumga yopishmaydi. Fayl yakuniy nomini faqat to'liq yuklanganda oladi. Bir hafta qayta urinilmagan bo‘lak o‘chiriladi.
- **Uzatishlar navbatda turadi, tezlik va qolgan vaqtni ko'rsatadi hamda qayta ishga tushiriladi.** Oyna pastidagi qator kutayotgan uzatishlarni ketayotganlari ostida, har bir ketayotgan uzatish yonida tezlik va qolgan vaqtni, muvaffaqiyatsiz yoki to'xtatilgan uzatishda esa «Qayta urinish» tugmasini ko'rsatadi. Bir vaqtda ko'pi bilan uchta uzatish ketadi, qolganlari kutadi va joy bo'shaganda o'zi boshlanadi; kutayotganini bekor qilish mumkin. Tezlik sakramasligi uchun yumshatiladi va qolgan vaqt hisoblanadi. Muvaffaqiyatsiz yoki bekor qilingan uzatishni o'sha sozlamalar bilan qayta boshlash mumkin.
- **Fayl xossalari va kirish huquqlari.** SFTP ekranida fayl yoki papkani tanlang va «Xossalar»ni bosing: oyna yo'l, hajm, sanalar, ega va guruhni, havola uchun esa u qayerga ko'rsatishini ko'rsatadi. Huquqlar ega, guruh va boshqalar uchun o'qish, yozish va bajarish belgilari, setuid/setgid/sticky yoki sakkizlik sonni kiritish orqali o'zgartiriladi — ikkalasi bir-biriga mos turadi va «Qo'llash» bosilmaguncha hech narsa yuborilmaydi. Server yoki shu kompyuterdagi fayl yoki papka uchun ilova endi hajmi, sanalari, egasi va huquqlarini (`rwxr-xr-x`, setuid/setgid/sticky bilan) ko'rsata va huquqlarni o'zgartira oladi; ega va sanalarga tegilmaydi. Simvolik havola o'zi ko'rsatayotgan manzil bilan havola sifatida ko'rsatiladi.
- **Serverdagi root fayllarini sudo orqali ochish mumkin.** SFTP ekranidagi server panelida `root` tugmasi bor: avval parolsiz urinadi va faqat server talab qilsa sudo parolini so'raydi — parol bir marta yuboriladi va hech qayerda saqlanmaydi. Root yoqilganida panel buni qizil rangda ko'rsatadi, oddiy foydalanuvchiga esa bir bosishda qaytiladi. Panel alohida kanalda `sudo` ostida ishga tushirilgan `sftp-server` bilan gaplashadi, shuning uchun u allaqachon qiladigan hamma narsa — ro'yxat, nusxalash, tahrirlash — root huquqlari bilan ishlaydi. Server so'rasa, sudo paroli bir marta yuboriladi va hech qayerda saqlanmaydi.
- **Serverdagi faylni o'zingizning muharriringizda tahrirlash mumkin.** Server panelida faylni tanlang va «Muharrirda tahrirlash»ni bosing: fayl vaqtinchalik nusxaga yuklanadi va odatda ochadigan dasturingizda ochiladi; saqlasangiz, o'zgarish serverga o'zi qaytadi. Tahrirlayotganingizda serverdagi fayl o'zgargan bo'lsa, siz qaror qilmaguningizcha hech narsa ustiga yozilmaydi. Oldingi versiya yonida `.darwaza-bak` bo'lib qoladi, fayl huquqlari saqlanadi, vaqtinchalik nusxa esa tugatganingizda va keyingi ishga tushishda o'chiriladi. Tahrirdagi har bir fayl uchun oyna pastida qator bor — ochiq, yuborilmoqda, saqlandi, — serverdagi fayl o'zgargan bo'lsa, u ustidan yozish yoki yubormaslikni so'raydi; rad etsangiz, serverga tegilmaydi va nusxangiz qayerdaligi ko'rsatiladi. Tizim ochish o‘rniga bajaradigan fayl (`.bat`, `.js`, `.vbs`, `.command`, `.desktop` va shunga o‘xshashlar) nusxasi `.txt` qo‘shimchasini oladi: u kompyuteringizda ishga tushmaydi, muharrirda ochiladi. Ramziy havolani tahrirlash u ko‘rsatgan faylni tahrirlaydi, havola esa havolaligicha qoladi.
- **Papka yo‘li bo‘laklarga ajratilgan ko‘rinishda.** Yuqori papka bo‘lagi bosilsa unga o‘tiladi, joriy bo‘lak bosilsa butun yo‘lni tahrirlash ochiladi; Enter o‘tishni tasdiqlaydi, Esc bekor qiladi.
- **Fayl ro‘yxatlarini nomi, hajmi va sanasi bo‘yicha saralash mumkin.** Sarlavha bosilsa ustun tanlanadi, qayta bosilsa yo‘nalish o‘zgaradi; papkalar yuqorida, `..` esa birinchi qatorda qoladi.
- **Fayl panellaridan klaviatura bilan foydalanish mumkin.** Strelkalar tanlovni ko‘chiradi, Shift+strelkalar kengaytiradi; Enter ochadi, Backspace yuqori papkaga o‘tadi, F2 nomini o‘zgartiradi, Delete tasdiq so‘raydi, F5 ro‘yxatni yangilaydi.
- **`..` qatori ikkala fayl panelida yuqori papkani ochadi.** Ikki marta bosish yoki Enter ishlaydi; fayl tizimi ildizida bu qator ko‘rinmaydi.
- **Ichida fayllari bor papkani fayl panellaridan o‘chirish mumkin.** Avval faqat bo‘sh papka o‘chirilardi. Endi dastur avval ichida nima borligini sanaydi va bir marta so‘raydi: nechta fayl va papka o‘chiriladi, ular qancha joy egallaydi — va bu butunlay, qaytarib bo‘lmasligini ochiq aytadi. Havolalarning o‘zi o‘chiriladi, ular ko‘rsatgan narsa tegilmaydi. Uzoq o‘chirishni to‘xtatish mumkin; xato bilan to‘xtasa, panel o‘chirib bo‘lmagan faylni va qanchasi allaqachon o‘chirilganini aytadi. Serverlarda ham, kompyuteringizda ham ishlaydi.

### O‘zgartirildi

- **SFTP ekranidagi fayllar ro‘yxati jadvalga aylandi.** Ustunlar: nom va uning ostida huquqlar (`drwxr-xr-x`), o‘zgartirilgan sana, hajm, egasi va guruhi, turi. Bo‘sh joy yo‘q — qiymat bo‘lmasa, chiziqcha turadi. Tor panelda avval tur, keyin egasi ustuni yashiriladi; aylantirganda sarlavhalar o‘z ustunlari ustida qoladi.
- **Panellar orasidagi strelkali tasma olib tashlandi** — uning joyi panellarga berildi. Narigi tomonga nusxalash endi panelning o‘z tugmalar qatoridagi tugma bilan; panellar orasida sudrash avvalgidek ishlaydi.
- **Fayl xossalarida ega va guruh nomi bilan ko‘rsatiladi**, faqat raqam bilan emas — serverda ham, shu kompyuterda ham. Nomi noma’lum bo‘lsa, raqam ko‘rsatiladi.
- **Terminal varag‘idagi fayl paneli va «Fayllar» ekrani endi bir xil paneldan foydalanadi.** Yuqori papkaga o‘tish, klaviatura, saralash va tahrirlanadigan yo‘l bo‘laklari ikkala joyda bir xil ishlaydi.

### Tuzatildi

- **Portni `localhost`, `::1` va `127.x.x.x` manzillarida yo'naltirish endi «port tarmoqqa ochiladi» ogohlantirishini ko'rsatmaydi.** Bu manzillarni faqat sizning kompyuteringiz tinglaydi; qolgan barcha manzillar uchun ogohlantirish saqlangan.
- **Ro'yxatning pastki serverlaridagi «⋯» menyusi endi kesilmaydi.** U jadval ichida ochilar edi va oxirgi qatorlarda ro'yxatning pastki cheti uni yashirardi — bandlar faqat aylantirgandan keyin ko'rinardi. Endi menyu oyna ustida chiziladi, pastki chetda yuqoriga ochiladi, Esc, chetga bosish va aylantirish bilan yopiladi hamda klaviaturadan ishlaydi.
- **Qadam xatosida to‘xtagan reja endi «taqiqlangan qadamda to‘xtatildi» deb nomlanmaydi.** Natija oynasi haqiqiy sababni — xato yoki taqiqlangan qadamni — aytadi va nechta qadam bajarilganini ko‘rsatadi. Reja muddati tugasa yoki agent uzilsa, kartochka ochiq bo‘lsa, klaviatura fokusi nofaol tugmada qolmay, kartochkani yopadigan tugmaga o‘tadi.
- **Sinxronlashga kirish qayta ishga tushirishdan keyin saqlanadi.** Saqlangan kirish hech qachon qayta o'qilmasdi: dastur qayta ishga tushirilgach, akkauntdan chiqqandek ko'rinardi. Endi u ishga tushishda, master-parol ishlatsangiz esa omborni ochgan zahoti tiklanadi.
- **Tasdiq oynasi ochilgan zahoti kelgan rejani o'tkazib yubormaydi, sust bildirishnoma xizmati esa uni kechiktirmaydi.** Agent rejasi oynaga faqat tizim bildirishnomasi qaytgandan keyin yuborilardi, Linux'da bu chaqiruv bloklanadi; bildirishnoma xizmati sekin javob bersa yoki javob bermasa, reja juda kech chiqar yoki chiqmas va ko'rilmay muddati o'tardi. Endi reja oynaga birinchi boradi, bildirishnoma esa chetda ishlaydi, oyna esa kutayotgan rejalarni so'ramasdan oldin rejalarga obuna bo'ladi.
- **Agent tasdiq so'raganda yig'ilgan yoki yashirilgan oyna ko'rsatiladi.** Avval tasdiq besh daqiqagacha kutardi, faqat panelda miltillardi, hech kim ko'rmagan reja esa muddati o'tib ketardi. Endi oyna qaytariladi (fokusni olmasdan), jurnalda esa u qanday holatda bo'lgani yoziladi.
- **Agent tasdiqlash oynasi so'rayotgan sessiyani nomlaydi.** Avval u yerda «noma'lum mijoz» (ruscha, istalgan til o'rtasida) edi. Endi agent sessiyasining nomi ko'rsatiladi, masalan `darwaza-cyber (claude-code)`, sessiyaning o'zidan olinadi; hech narsa ma'lum bo'lmasa, oyna sizning tilingizda «noma'lum» deb yozadi.
- **Darwaza endi o'zining ikkinchi nusxasini ochmaydi.** Oynalar orasida almashtirish yoki ishga tushirgichdan qayta ishga tushirish har safar yangi jarayon yaratardi. Endi qayta ishga tushirish allaqachon ochiq oynani oldinga chiqaradi.
- **Yangilangach yangi fayllarni osongina ko‘rish mumkin.** Ular tanlanadi va ikki soniya ajratib ko‘rsatiladi; birinchi yangi yozuv ekrandan tashqarida bo‘lsa, ro‘yxat unga aylantiriladi. Oddiy yangilashda aylantirish o‘rni saqlanadi.
- **SFTP orqali fayllarni yuklab olish sekin va uzoq serverlarda bir necha barobar tez.** Ilova keyingi 32 KiB'ni faqat oldingisiga javob kelgandan keyin so'rardi, shuning uchun kechikishi katta kanalda 40 MB fayl daqiqalab yuklanardi, oddiy `ssh` esa tez ishlardi. Endi bir vaqtda ko'p so'rov yo'lda bo'ladi (OpenSSH'ning `sftp` kabi): fayl panellarida, papkalarni nusxalashda, serverlar o'rtasida va agent uchun. Serverga yuklash ham chuqurroq so'rov oynasini oldi.
- **Nusxalash, yuklash yoki tahrirdan keyin fayllar ro'yxati endi sakramaydi.** Avval ro'yxat noldan qayta o'qilardi: tanlov yo'qolar, aylantirish o'rni qaytishi mumkin edi. Endi ro'yxat joyida yangilanadi, tanlov o'sha fayllarda qoladi, dastur esa qaysi yozuvlar yangi ekanini biladi (panel ularni keyingi o'zgarishda ajratib ko'rsatadi).
- **Agent yana systemd unit fayllarini yoza oladi.** `.service` yoki `.timer` yozilgach, ilova uni qayta ishga tushirishdan oldin tekshiradi, lekin tekshiruv fayl nomisiz ishga tushar, doim xato berar va har qanday unit orqaga qaytarilardi. Endi yozilgan faylning o‘zi tekshiriladi; `.conf` qo‘shimchalarini bu buyruq tekshirmaydi, ular o‘zgarishsiz yoziladi.
- **Mac’da «Darwaza qaroringizni kutmoqda» bildirishnomasi macOS Bildirishnomalar markazi orqali keladi.** Avval u Apple macOS 11 da qo‘llab-quvvatlashni to‘xtatgan mexanizm orqali yuborilardi va jimgina ko‘rinmay qolishi mumkin edi. Endi macOS ruxsatni ishga tushganda emas, birinchi haqiqiy bildirishnomada so‘raydi, bildirishnomani bosish esa Darwaza oynasini oldinga chiqaradi. Bildirishnomalar Tizim sozlamalarida o‘chirilgan bo‘lsa, Dock’dagi belgi baribir sakraydi, rad etish esa yo‘qolmaydi — dastur jurnaliga yoziladi.

### Xavfsizlik

- **Windows va macOS’da serverdan yuklab olingan har bir fayl endi internetdan kelgan deb belgilanadi** (Windows’da Zone.Identifier, macOS’da karantin), tizim ishga tushirishdan oldin so'raydi. Ilgari belgi faqat tashqariga sudrab olib chiqiladigan nusxalarga va faqat Windows’da qo'yilardi. Belgini qo'yib bo'lmasa (masalan, FAT disk), fayl baribir yuklanadi, sabab jurnalga yoziladi. Linux’da hech narsa o'zgarmaydi.
- **Serverlar ro'yxatida AGENT ruxsatini yoqayotganda yordamchi nimaga ega bo'lishi sanab ko'rsatiladi.** Tasdiqlash oynasi ochiq aytadi: server logini ocha oladigan barcha fayllar, ulardagi parol va kalitlar bilan birga, so'ramasdan o'qiladi; saqlangan sudo buyruqlari ro'yxat bilan ko'rsatiladi; o'qilganini yordamchi o'z AI-xizmatiga uzatishi mumkin; o'zgarishlar faqat siz tasdiqlagandan keyin bajariladi. Ruxsat o'chirilganda allaqachon tasdiqlangani oxirigacha bajarilishi ham aytilgan.
- **Server kalitlarining barmoq izlari `known_hosts` importida ham to'liq ko'rinadi.** Ilgari import ro'yxatidagi uzun barmoq izi ko'p nuqta bilan kesilardi — shu jumladan saqlangan kalitni yangisi bilan solishtirish kerak bo'lgan ziddiyat qatorida ham. Server kalitini tasdiqlash oynasida esa fokus endi doim «Uzilish» tugmasida turadi, so'rovlar ketma-ket kelganda ham: tasodifiy Enter «ishonaman» degani emas. Bundan tashqari, har bir so'rov paydo bo'lgandan keyingi dastlabki lahzalarda ishonch tugmasi faol emas — ikki marta bosish keyingi server kalitiga ishonib yubormaydi.
- **Agentning fayldagi o‘zgarishlari joyma-joy ko‘rsatiladi.** Bir-biridan uzoq ikki o‘zgarish ilgari butun o‘rtasi qayta yozilgandek ko‘rinardi. Satr oxirlari almashgani va oxirgi yangi satr yo‘qolgani ham ko‘rinadi.
- **Qayta ishga tushirish bosh parol urinishlari chegarasini endi nolga tushirmaydi.** Noto‘g‘ri urinishlar soni va tanaffus saqlanadi, parallel urinishlar bitta chegaraga bo‘ysunadi, ikkinchi omilning noto‘g‘ri kodi ham shu tanaffusga olib keladi.
- **Agent rejasi oynasi yashirin belgilarni ko‘rsatadi.** Ko‘rinmas va matnni teskari o‘giradigan belgilar (U+202E, nol kenglikdagi, g‘ayrioddiy bo‘shliqlar) endi ko‘rinadi, masalan `⟨U+202E⟩`: siz aynan bajariladigan narsani tasdiqlaysiz.
- **Ketib qolgan agentning rejasini endi tasdiqlab bo‘lmaydi.** Siz qaror qilayotganda agent uzilsa, uning rejasi olib tashlanadi. Tasdiqlangan reja oxirigacha bajariladi.
- **Agent o‘qiy olmagan fayliga endi yozmaydi.** Har qanday o‘qish xatosi «fayl yo‘q» deb hisoblanardi: nusxa olinmasdi, qaytarish esa faylni o‘chirardi. Endi faqat haqiqatan yo‘q fayl yaratiladi; UTF-8 bo‘lmagan yoki siz qaror qilayotganda o‘zgargan faylga tegilmaydi. Nusxa faylning o‘z huquqlarini oladi, oldingi nusxa `.darwaza-bak.1` bo‘lib qoladi.
- **Signal bilan to‘xtatilgan reja qadami muvaffaqiyatsiz hisoblanadi** va rejani to‘xtatadi.
- **Himoyalangan fayllar yo‘l qanday yozilmasin taniladi** (`/etc//shadow`, `/etc/./sudoers`), `.ssh`, `/etc/ssh`, `/etc`, `/root` va `/home` ni agent butunlay ko‘chira yoki o‘chira olmaydi. `~/.ssh`, kirish skripti yoki Darwaza ma’lumotlariga yuklab olish rejada alohida ko‘rsatiladi.
- **Agent rejasidagi buyruq bajariladigan tartibda o‘qiladi.** Buyruq yoki farq qatoridagi ibroniy yoki arab harflari ekranda yonidagi belgilar o‘rnini almashtirar, tasdiqlangan buyruq esa bajarilganidan boshqacha ko‘rinishi mumkin edi. Endi buyruqlar va farq qatorlari doim chapdan o‘ngga, belgima-belgi ko‘rsatiladi.
- **Almashtirilayotgan fayl yuklanayotganda serverda boshqalarga ochiq emas.** Mavjud fayl ustiga yuklash (agent tomonidan yoki tahrirni saqlashda) yangi faylni standart huquqlar (`0644`) bilan yaratib, eski huquqlarni faqat yozishdan keyin qaytarardi: shu vaqt davomida `0600` huquqli `.env` yoki kalitni serverning istalgan foydalanuvchisi ocha olardi. Endi yangi fayl darhol eski huquqlar bilan yaratiladi, ularni aniq qaytarib bo‘lmasa, yuklash bekor qilinadi. Fayl faqat yangi sifatida yaratiladi, shuning uchun shu yo‘lga qo‘yilgan ramziy havola ishlamaydi. Root sifatida ishlaganda fayl egasi va guruhini ham saqlaydi: uni avval o‘qigan xizmat endi ham o‘qiy oladi.
- **Agent bayroqni qo'shtirnoqqa olib, tasdiqsiz kod ishga tushira olmaydi.** «O'qish» tekshiruvi so'zlarni harfma-harf solishtirardi, shuning uchun `find / '-exec' sh '-c' …` (yoki `"-delete"`, `\-exec`) zararsiz qidiruv deb qabul qilinib, so'ramasdan bajarilardi. Endi qo'shtirnoq va teskari chiziq qobiq qilgandek olib tashlanadi, bir ma'noli o'qib bo'lmaydigan hamma narsa (`$`, yopilmagan qo'shtirnoq, qavslar) tasdiqlashga o'tadi. Zararsiz so'zlar atrofidagi oddiy qo'shtirnoqlar avvalgidek o'tadi.
- **«Hech qachon, tasdiq bilan ham» taqiqi endi o'ramalar orqali ham ko'radi.** `sudo mkfs`, `env reboot`, `nice`/`timeout`/`nohup …`, `bash -c "mkfs …"`, `eval`, `su -c`, `xargs` va `find -exec` o'tib ketardi, chunki faqat birinchi so'z tekshirilardi.
- **Yozish shakli bor «o'qiydigan» buyruqlar qattiqlashtirildi:** `journalctl --vacuum-size`/`--rotate`, `ss -tK`/`-D`, `date -s` yoki yalang'och sana, `hostname NOM` va `file -C` endi tasdiq talab qiladi.
- **Agent «siz uchun terayotgan» buyruq o'zi bajarila olmaydi.** bash va zsh'da Ctrl-O (`\x0f`) terilgan qatorni bajaradi, Tab va Esc esa qobiqni boshqaradi; endi har qanday boshqaruv belgisi rad etiladi, qator faqat teriladi, Enter esa sizda qoladi.
- **To‘satdan boshqa turdagi kalit ko‘rsatgan server endi «kalit o‘zgardi» ogohlantirishini oladi.** Ma’lum kalitlar «host va kalit turi» juftligi bo‘yicha qidirilardi, shuning uchun ed25519 kaliti bilan tanish server ECDSA kaliti bilan javob bersa, siz xotirjam «yangi host» savolini ko‘rardingiz. Kalit turini javob beruvchi, jumladan o‘rtadagi tajovuzkor tanlaydi — bu ogohlantirishni chetlab o‘tishning oson yo‘li edi. Endi hostning har qanday qabul qilingan kaliti hisobga olinadi, ogohlantirishda esa avvalgi kalit turi bilan ko‘rsatiladi.
- **Master parol yoqilganda sinxronlash hisobining kaliti ham u bilan yopiladi.** Sinxronlangan hostlar va snippetlarni ochadigan kalit hamda kirish tokeni master parol yoqilgan bo‘lsa ham doim tizim keyring’ida saqlanardi — keyring’ni o‘qiy oladigan har qanday dastur ularni olishi mumkin edi. Endi ular serverlar parollari kabi saqlanadi: master parol yoqilgan paytda shifrlangan omborda, aks holda keyring’da, va master parol yoqilganda yoki o‘chirilganda boshqa sirlar bilan birga ko‘chadi.

## [0.1.2] — 2026-11-14

### Qo'shildi

- **macOS uchun Darwaza.** Bitta yig‘ma Apple Silicon’da ham, Intel’da ham ishlaydi. Dastur Developer ID sertifikati bilan imzolangan va Apple tomonidan tasdiqlangan, shuning uchun «noma’lum dasturchi» ogohlantirishisiz ochiladi: `.dmg` faylni oching va Darwaza’ni Applications papkasiga torting. Mac’da yangilanishlar Linux’dagidek keladi.
- **Nom band bo‘lsa, dastur nima qilishni so‘raydi: almashtirish, ikkalasini qoldirish yoki o‘tkazib yuborish.** Papka uchun «almashtirish» birlashtirishni bildiradi: nomi bir xil fayllar almashtiriladi, qolgani joyida qoladi. Odatiy javob — «ikkalasini qoldirish», shuning uchun Enter hech narsani ustidan yozmaydi, bir nechta moslikda esa hammasiga bir marta javob berish mumkin. Almashtiriladigan fayl avval yoniga yoziladi va faqat to‘liq yetib kelgach eskisining o‘rniga turadi: aloqa uzilishi yoki «Bekor qilish» eski faylni o‘zgarishsiz qoldiradi.
- **Ikkala fayl panelida bir nechta fayl birdaniga:** Ctrl+bosish (Mac'da ⌘) yozuv qo‘shadi, Shift+bosish oraliqni tanlaydi. Tanlanganlar birga uzatiladi, sudraladi va o‘chiriladi; o‘chirish hammasi uchun bir marta so‘raydi.
- **Terminal varag‘idagi fayllar paneli papkalarni uzatadi, jarayonni ko‘rsatadi va to‘xtatiladi.** Strelkali tugmalar aylanuvchi belgi ostida bittadan fayl nusxalardi, papkani olmasdi, nomi bir xil faylni esa ustidan yozardi. Endi tugmalar, tomonlar orasida sudrash va fayl menejeridan tashlash pastdagi uzatishlar chizig‘i orqali ishlaydi: papka butunligicha ketadi, band nom haqida esa dastur so‘raydi. Uzatish tugagach, ikkala tomon o‘zi yangilanadi.
- **Fayl panellari: yashirin fayllar, sanalar, huquqlar, saralash va yo‘lni nusxalash.** Tugma nuqta bilan boshlanadigan nomlarni yashiradi va ko‘rsatadi — ikkala fayl panelida. Qatorlarda fayl qachon o‘zgargani ko‘rinadi, yon panelda keng oynada esa `rwxr-xr-x` ham; qator ustiga olib borilsa, ikkalasi ham ko‘rinadi. Server tomonida nom bo‘yicha saralash va tanlangan narsa yoki ochiq papka yo‘lini nusxalaydigan tugma bor.
- **Papkaga havola ikki marta bosish bilan ochiladi,** masalan, havola bo‘lgan `/var/www`. Faylga havolaga bosish tegmaydi.
- **Buferda rasm bo'lsa, Ctrl+V serverdagi dasturlarda, jumladan Claude Code'da ishlaydi.** Rasm SFTP orqali serverga faqat siz o'qiy oladigan fayl bo'lib yuboriladi, dasturga esa uning yo'li qo'yiladi. Bunday dastur faqat server buferini ko'radi, shuning uchun kompyuteringizdagi rasm unga yetib bormasdi. Rasm bo'lmasa, Ctrl+V avvalgidek `^V` yuboradi; fayllar server `/tmp` ni tozalamaguncha qoladi.

### O‘zgartirildi

- **Varaqlar yonidagi yozuv faqat ulanganingizni emas, aloqa yomonligini ham ko‘rsatadi.** Server tez javob berayotganda u yashil; javob 300 ms va undan uzoq kelsa yoki bitta o‘lchovga javob bo‘lmasa — to‘q sariq; 1,5 soniyadan boshlab yoki server javob bermay qo‘ysa — qizil, unda «Server javob bermayapti…» deb yoziladi. Avval tarmoq yo‘qolganda ham ulanish butunlay uzilmaguncha yashil «Ulangan» turardi. Yomon aloqa har ikki soniyada tekshiriladi, shunda tiklangani tezroq ko‘rinadi.

### Tuzatildi

- **Bo‘sh bo‘lmagan papkani o‘chirish nima uchun bo‘lmaganini tushuntiradi,** «Fayllar» ekranida esa yaratish, qayta nomlash yoki o‘chirishdan keyingi xato ro‘yxat yangilangan zahoti yo‘qolmaydi.
- **Serverda nomi band bo‘lgan faylni yuklash endi eskisini yo‘q qilmaydi.** Serverga tashlangan fayl shu nomdagisining o‘rnini egallardi, bekor qilish yoki aloqa uzilishi esa chala yuklangan nusxani o‘chirardi — natijada eski fayl butunlay yo‘qolardi. Endi yuklash keyingi bo‘sh nomni oladi, `hisobot (2).txt`, yuklab olishda bo‘lgani kabi.
- **macOS'da dastur tugmalar birikmalari Mac'dagi barcha dasturlar kabi Cmd bilan ishlaydi:** ⌘T, ⌘W, ⌘K, ⌘F, ⌘1…9, ⇧⌘D/⇧⌘E, ⇧⌘B, varaqlar esa yana ⇧⌘[ va ⇧⌘] bilan almashadi. Ctrl qobiqqa qoldi: Ctrl+W, Ctrl+K va Ctrl+F har qanday terminaldagidek ishlaydi. Option+strelkalar yana so‘zlar bo‘ylab yuradi — terminalda ham, kiritish maydonlarida ham, varaqlar va panellar esa ⌥⌘+strelkalar bilan almashadi. ⌘W butun oynani barcha sessiyalar bilan emas, varaqni yopadi. Menyudagi maslahatlar Mac belgilarini ko‘rsatadi.
- **Claude Code to'liq ekran rejimida, tmux va vim'da sichqoncha bilan nusxalash endi buferingizga tushadi.** Bu dasturlar matnni OSC 52 buyrug'i bilan yuboradi, terminal esa uni tushunmasdi. Faqat yozish qabul qilinadi va faqat shu terminal fokusda bo'lganda: server buferingizni o'qiy olmaydi.
- **Linux'da Ctrl+Shift+C to'g'ridan-to'g'ri tizim buferiga yozadi,** nusxalash xatosi esa yo'qolib ketmay, jurnalga tushadi.
- **Sekin tarmoqda varaqni yopish, yozish va server chiqishi endi kechikish o'lchovini kutmaydi.** Varaq yonidagi `ms` boshqa hamma narsa bilan bitta navbatda o'lchanardi va yo'qotishli tarmoqda har bir o'lchov sessiyani uch soniyagacha to'xtatardi. O'lchovlar, SFTP, agent buyruqlari va portlarni yo'naltirish endi terminal bilan yonma-yon ishlaydi, javob bermayotgan server bilan xayrlashish esa bir soniyadan oshmaydi.
- **macOS'da terminalda Option Meta sifatida ishlaydi.** `Option+b` va `Option+f` — qobiqda bir so‘z orqaga va oldinga — ESC-ketma-ketlik o‘rniga maxsus belgi yuborardi, shuning uchun so‘zlar bo‘ylab harakat ishlamasdi. Buning evaziga terminal ichida Option bilan maxsus belgi kiritish (masalan, «é» uchun `Option+e`) endi ishlamaydi.
- **macOS'da Cmd+C terminalda ajratilganni nusxalaydi.** Avval buni faqat Ctrl+Shift+C va Ctrl+Insert qilardi, tizimdagi tugmalar birikmasi esa hech narsa qilmasdi: terminal ajratishni sahifadan alohida saqlaydi, shuning uchun tizimga nusxalashga narsa yo‘q edi. Hech narsa ajratilmagan bo‘lsa, bosish tizimnikicha qoladi va kiritish maydonlarida nusxalash o‘zgarmaydi. Cmd+V avval ham qo‘yardi — unga tegilmadi.
- **macOS'da terminalda bufer ishlaydi va hech narsa so‘ramaydi.** O‘qish va yozish sahifa orqali emas, tizim buferi (NSPasteboard) orqali ketadi: dasturning o‘z sxemasida `navigator.clipboard` yo ruxsat so‘raydi, yo yo‘q, rasmni esa umuman bermaydi — shu sababli buferda ekran tasviri bo‘lgan Ctrl+V serverga yetib bormasdi. TIFF ko‘rinishida nusxalangan rasm PNG ga o‘giriladi. Rasm yonidagi matn avvalgidek matn hisoblanadi: serverga faqat aniq rasm bo‘lgani yuboriladi.

### Xavfsizlik

- **Linux'da dastur jurnali va nosozlik hisobotlarini endi kompyuterning boshqa foydalanuvchilari o‘qiy olmaydi.** Papkalar o‘qish uchun ochiq edi (`0755`), jurnal fayllari ham (`0644`), jurnalda esa xost nomlari, manzillar va yo‘llar bor. Endi papkalar `0700`, fayllar `0600`, allaqachon yozilganlari ham.

## [0.1.1] — 2026-11-05

### Qo'shildi

- **Jurnallar sozlamalarda ko'rinadi** (Hisobotlar): dastur jurnali uchun yo'l va «Papkani ochish» tugmasi hamda barcha hostlar bo'yicha AI yordamchi amallari ro'yxati, rad etilganlari bilan birga.
- **Mijoz dasturi endi ochiq manbali** (GPL-3.0-or-later litsenziyasi). Manba kodi, yig'ish ko'rsatmasi va ilova tarmoq orqali yuboradigan hamma narsa ro'yxati repozitoriyda; Darwaza nomi va logotip litsenziyaga kirmaydi.
- **SFTP ekranida papkalar butunlay uzatiladi — ikkala yo'nalishda va ikki server o'rtasida to'g'ridan-to'g'ri.** Jarayon papkaning umumiy hajmi bo'yicha ko'rinadi, uzatishni bekor qilish mumkin, xatoda esa xabar to'xtagan faylni nomlaydi. Hech narsa ustiga yozilmaydi (nusxa `proj (2)` kabi bo'sh nom oladi), simvolik havolalar bo'ylab yurilmaydi va nusxalanmaydi, yarim nusxalangan fayl o'chiriladi. Serverlar o'rtasida nusxalash diskingizga tegmasdan dastur orqali oqim bilan ketadi.
- **SFTP — yon panelning doimiy bandi, o'z ekrani bilan.** Ikki panel, har birida shu kompyuter yoki ro'yxatdagi istalgan server: ikkita serverni yonma-yon ochish, papkalarni ko'rish, papka yaratish, nomini o'zgartirish, o'chirish (tasdiq bilan) va fayllarni kompyuter va server o'rtasida tugma yoki sudrab nusxalash mumkin. Hostning terminal varag'i ochiq bo'lsa, uning ulanishi ishlatiladi, aks holda alohida «faqat fayllar uchun» ulanish qilinadi (serverda qobiqsiz).
- **Yon panel sarlavhasida dasturning haqiqiy versiyasi ko'rsatiladi** — qotirilgan «v0.1» o'rniga.
- **AI yordamchi kanali (agent ruxsati) endi Windows'da ham ishlaydi.** Dastur va `darwaza-mcp` nomi tokendan hosil qilinadigan nomlangan kanal orqali muloqot qiladi: kanal nomini dasturdan oldin band qilib, tokenni qo'lga kiritib bo'lmaydi. Token har bir so'rovda baribir tekshiriladi.
- **Ro'yxatda tanlangan hostda Probel tahrirlashni ochadi** (qalam), Enter avvalgidek ulaydi; qator maslahati buni aytadi.

### O'zgardi

- **Terminalda yolg'iz Ctrl+V hech narsa qo'ymaydi:** qobiqqa faqat `^V` yuboriladi; qo'yish — Ctrl+Shift+V va Shift+Insert.
- **Dastur parollaringizni saqlaydigan nomlar o'zgardi** (tizim kalitlar ombori (keyring)dagi yozuv va master-parol tekshiruv satri endi eski ishchi nom emas, Darwaza deb ataladi). Eski yozuvlar birinchi o'qishda yoki master-parol kiritilganda o'zi ko'chiriladi; hech narsani qayta kiritish shart emas.
- **SFTP ekranida fayl ro'yxatlari va yo'l satrida shrift kattaroq,** uzun yo'l yoki nom bo'lganda o'ng panel oyna chetidan chiqib ketmaydi.
- **«Ishga tushganda oldingi varaqlarni ochish» endi odatda o'chiq.** Dastur varaqlarsiz toza ishga tushadi; sozlama yoqilsa, avvalgidek ishlaydi. Avval saqlangan varaqlar o'chirilmaydi — sozlamani yoqsangiz qaytadi.
- **Host shaklidagi AI yordamchi sozlamalari pastdagi bitta yig'iladigan bo'limga — «AI yordamchi uchun» — jamlandi, odatda yig'ilgan.** Kirish, xavf haqidagi ogohlantirishlar, faqat o'qish uchun sudo buyruqlari va yordamchi eslatmalari shu yerda; eslatmalar bloki yordamchi biror narsa yozgandagina chiqadi. Yig'ilgan bo'lim qiymatlarni saqlaydi, sarlavhadagi belgi esa kirish yoqilganini yoki eslatmalar borligini ko'rsatadi.

### Tuzatildi

- **Windows uchun yig'ish:** ssh-agent orqali kirish va agentni uzatish endi unix-soketga bog'liq emas; OpenSSH agenti ishlatiladi (`\\.\pipe\openssh-ssh-agent` yoki `SSH_AUTH_SOCK`da kanal yo'li bo'lsa, o'sha).
- **«ssh-agent mavjud emas» xabari endi faqat Unix uchun o'zgaruvchini atamaydi.** Windows'da agent `SSH_AUTH_SOCK`da emas, OpenSSH nomli kanalida turadi; maslahat endi tizimingizdagi ssh agent ishlayotganini tekshirishni so'raydi.
- **Foydalanilmayotgan hisoblarning parollari ham keyring'dagi yangi nomga ko'chadi.** Nomi o'zgargach, parol faqat o'qilganda ko'chardi; hostsiz hisob eski nom ostida abadiy qolardi. Endi birinchi ishga tushishda bitta o'tishda hammasi ko'chadi, keyring mavjud bo'lmasa — keyingi ishga tushishda takrorlanadi.
- **Yordamchi rejasini tasdiqlash oynasi to'liq sizning tilingizda.** Qadam nega taqiqlangani sababi, qadam turlarining nomlari (tekshiruv, tahrir, xizmat…) va «taqiqlangan / o'tkazib yuborilgan» sanagichlari avval interfeys tilidan qat'i nazar ruscha yoki inglizcha edi.
- **Yon panel pastidagi yozuv endi kesilmaydi.** «Lokal rejim · sinx o'chiq» rus interfeysida chetidan chiqib ketardi, endi keyingi qatorga o'tadi.
- **Agentni uzatish endi serverdagi `ssh` va `git`ni qotirmaydi.** Kompyuteringizda agent bo'lmasa (yoki `SSH_AUTH_SOCK` bo'sh joyga ishora qilsa), Darwaza uzatishni so'ramaydi, allaqachon ochilgan kanalni esa darhol yopadi — avval masofadagi buyruq hech qachon kelmaydigan javobni kutish vaqti tugaguncha kutardi.
- **Ctrl+Shift+V va Shift+Insert Linux (Wayland)da boshqa ilovalarda nusxalangan matnni qo'yadi.** Avval faqat Darwazaning o'zida nusxalangan matn qo'yilar, begona matn jimgina e'tiborsiz qolardi; endi buferni ilovaning o'zi o'qiydi, o'qish xatosi esa yo'qolib ketmay, jurnalga tushadi.
- **Host manzili, foydalanuvchi nomi va nomidagi chetki bo'sh joylar endi ulanishni buzmaydi.** « 1.1.1.1» deb saqlangan host «root@ 1.1.1.1»ga ulanib, ishlamasdi. Endi chetki bo'sh joylar saqlashda va ulanishda olib tashlanadi, avval saqlangan yoki import qilingan hostlarda ham; bo'sh qiymat va manzil ichidagi bo'sh joy esa tushunarli xato bo'ladi.
- **Mavjud hostni tahrirlash endi parolni qayta kiritishni talab qilmaydi.** Guruh yoki nomni o'zgartirish uchun parolni qayta kiritish kerak edi; endi bo'sh maydon «saqlanganini qoldirish» degani, parol faqat host yaratishda majburiy.

### Xavfsizlik

- **Windows'da agent kanali boshqa foydalanuvchilardan yopiq, token esa profil bilan ketmaydi.** Kanal faqat joriy foydalanuvchi uchun yaratiladi, `darwaza-mcp` tokenni kanal aynan sizning jarayoningiz yaratganiga ishonch hosil qilgandan keyingina yuboradi, token fayli esa `%LOCALAPPDATA%`da (ko'chma profilda emas) faqat sizga ruxsat bilan turadi.

## [0.1.0] — 2026-11-01

Darwaza'ning birinchi ommaviy chiqarilishi — butunlay sizning kompyuteringizda
ishlaydigan SSH-mijoz. Akkaunt va qurilmalar o'rtasidagi sinxronlash ixtiyoriy;
server ma'lumotlaringizni o'qiy olmaydi, ular qurilmaning o'zida shifrlanadi.

### Asosiysi

- **Akkauntsiz va tarmoqsiz ishlaydi.** Bu «bepul tarif» emas, tamoyil: hostlar,
  kalitlar, terminal, SFTP va portlarni yo'naltirish lokal ishlaydi, sinxronlash
  xatosi hech narsani to'sib qo'ymaydi.
- **Hostlar va guruhlar.** Guruh, kalit va tekshiruv holati ko'rsatilgan jadval,
  qidiruv va filtrlar. Host ikki marta bosish yoki Enter bilan ulanadi.
  `~/.ssh/config` va `known_hosts` importi; qarama-qarshi kalitlar alohida
  ko'rsatiladi.
- **Varaqlar va panellar bilan terminal.** Istalgan joylashuvda to'rttagacha
  panel: Ctrl+Shift+D o'ngga, Ctrl+Shift+E pastga bo'ladi, ajratgichlar sichqoncha
  bilan suriladi, varaqni terminal chetiga tashlash mumkin. Varaqning kontekst
  menyusi: nusxalash, nomini o'zgartirish, bo'lish, qayta ulanish, boshqalarini
  yopish. Alt+strelkalar varaqlar va panellarni almashtiradi; bufer bo'yicha
  qidiruv, chiqishdagi xatcho'plar, sessiyani asciinema formatida yozib borish,
  buyruqlar palitrasi (Ctrl+K), terminalning oltita mavzusi.
- **Nusxalash va qo'yish — kutilmagan hodisalarsiz.** Ctrl+Shift+V va
  Shift+Insert matnni butunlay va roppa-rosa bir marta qo'yadi — ko'p qatorli
  parcha o'qib ulgurmasingizdan qator-qator bajarilib ketmaydi. Ctrl+Shift+C va
  Ctrl+Insert tanlanganni nusxalaydi. Tezkor tugmalar kirill klaviatura
  tartibida ham ishlaydi.
- **Varaqlar qayta ishga tushirilgandan keyin qaytadi** — birin-ketin, parol
  so'rovlari birdaniga to'kilib kelmasligi uchun. Sozlamalarda o'chirib qo'yish
  mumkin.
- **Ulanish: parol, kalit, SSH-agent, ProxyJump, agentni uzatish, interaktiv
  autentifikatsiya.** Host kaliti birinchi ulanishda tekshiriladi; mos
  kelmasa — alohida ogohlantirish.
- **Ulanmasa, nima uchunligi aytiladi:** server ulanishni rad etdi, hisob
  ma'lumotlarini qabul qilmadi, host nomi topilmadi — interfeys tilida, dvigatelning
  xom satrlarisiz.
- **SFTP** — ikki panel, navigatsiya, fayllarni oqim bilan uzatish. Terminal
  yon panelidagi «Fayllar» tugmasi joriy sessiyaning fayllarini ochadi.
- **Portlarni yo'naltirish** — lokal, masofaviy va dinamik (SOCKS5), ulanishda
  avtomatik ishga tushish bilan.
- **Snippetlar** — `{{host}}`, `{{user}}`, `{{port}}`, `{{name}}` o'rniga qo'yish
  bilan.
- **Sirlar tizim omborida** (KWallet, GNOME Keyring), bazada parollar yo'q.
  Sozlamalardagi yangi bo'lim ular aynan qayerda saqlanishini ko'rsatadi. Ombor
  bo'lmasa, dastur parol kiritishdan oldin ogohlantiradi va master-parol yoki
  ulanishda kiritishni taklif qiladi.
- **Master-parol** (Argon2id + AES-256-GCM) va uning ustiga ikkinchi omil (TOTP).
- **Akkaunt va qurilmalar o'rtasida sinxronlash** — ixtiyoriy. Unutilgan parolni
  qog'ozdagi kalit bilan tiklash mumkin: ro'yxatdan o'tishda beriladigan 32
  belgi. Pochta orqali tiklash yo'q va hech qachon bo'lmaydi — server sizning
  nusxangizni o'qiy olmaydi, bu tizimning tuzilishi, kamchilik emas.
- **Yangilanishlarni tekshirish** — faqat «Dastur haqida»dagi tugmani bossangiz;
  dastur o'zicha tarmoqqa chiqmaydi. Yuklab olingan yangilanish imzo bilan
  tekshiriladi.
- **Interfeysning oltita tili:** uz, ru, en, kk, ky, tr. Yorug' va qorong'i
  mavzular, Darwaza palitrasi, shriftlar dastur ichida.
- **Nosozlik hisobotlari diskka.** Yig'ish sukut bo'yicha o'chiq; dastur hech
  qayerga hech narsa yubormaydi.

### AI yordamchi (agent ruxsati)

Yordamchi faqat siz unga ruxsat bergan hostlar bilan ishlaydi va o'qishdan
tashqari sizning tasdig'ingizsiz hech narsa qilmaydi.

- **Tasdiqlash bilan reja.** Yordamchi o'zini qanday atagani, qaysi sessiyadan
  ekani, server manzili, foydalanuvchi va avtomatik rad etishgacha qancha vaqt
  qolgani ko'rinadi. Qadamlar mohiyati bo'yicha belgilangan (tekshiruv, xizmat,
  fayl tahriri, oddiy buyruq), fayl tahrirlari qator-baqator farq bilan
  ko'rsatiladi. Xavfsiz amal — rad etish — fokusda turadi.
- **Taqiqlangan qadam ko'rsatiladi, lekin hech qachon bajarilmaydi.** U sabab
  bilan birga chizib qo'yiladi, bajarilish undan oldin to'xtaydi.
- **Rejaning natijasi yolg'on muvaffaqiyatsiz:** nechta qadam bajarildi, xato
  qayerda, nima taqiqlangan, nima ishga tushmadi. Natijada buyruqlar chiqishi
  yo'q — unda parollar bo'lishi mumkin. Muddati o'tgan reja belgilanadi va uni
  tasdiqlab bo'lmaydi.
- **Qaror kerak bo'lganda dastur sizni chaqiradi:** vazifalar panelidagi
  belgi yonadi va bildirishnoma keladi. Unda na buyruqlar, na host nomlari bor.
  KDE Plasma (Wayland)da bildirishnoma jiddiy bo'lib, o'zi yopilmaydi.
  Sozlamalarda o'chirib qo'yish mumkin.
- **Yordamchi nima qila oladi:** server haqida bir chaqiruvda xulosa, fayllarni
  qidirish, ishlayotgan paytda jurnallarni o'qish, katta konfiguratsiyalarni
  o'zgarishni tasvirlab tahrirlash, xizmatlarni xavfsiz qayta ishga tushirish
  (oldin konfiguratsiya, keyin holat tekshiriladi), serverdagi fayllar bilan
  ishlash, serverlar o'rtasida to'g'ridan-to'g'ri nusxalash, o'zi yopiladigan
  tunnel orqali ichki xizmatlarga kirish, sizning snippetlaringiz (sukut bo'yicha
  o'chiq alohida tumbler orqali), server haqida eslatma va avvalgi amallar
  jurnali.
- **Alohida sudo buyruqlari** yordamchiga muayyan hostda ro'yxat sifatida ruxsat
  etilishi mumkin. Ro'yxatsiz hech narsaga ruxsat yo'q.
- **Buyruq terilgan varaq.** Yordamchi o'zi qila olmaydigan narsa uchun buyruqni
  terminalga teradi, Enter'ni esa siz bosasiz.

### Xavfsizlik

- **12 belgidan qisqa master-parol qabul qilinmaydi** — tekshiruv faqat oynada
  emas, yadroda.
- **Sessiya yozuvlari va baza kompyuterning boshqa foydalanuvchilaridan
  yopilgan.** Yozuvda terminalning butun chiqishi bor — konfiguratsiyalar,
  tokenlar, parollarning aks-sadosi. Ma'lumotlar va yozuvlar katalogi — `0700`,
  fayllar — `0600`.
- **Akkaunt parolini almashtirish sinxronlangan ma'lumotlarga xavf solmaydi.**
  Yozuvlar alohida kalit bilan shifrlanadi, parol uni faqat ochadi.
- **Tasdiqlangan rejaning qadami o'rtasida uzilmaydi** (15 daqiqagacha), server
  yarim o'zgargan holda qolmasligi uchun; faqat o'qiydigan buyruq 30 soniyadan
  keyin uziladi.
- **Yordamchining hostga ruxsatini yoqish alohida tasdiqni talab qiladi;**
  o'chirish darhol bajariladi.

### Asos

Hammasi nimadan boshlangani (birinchi ishlaydigan versiya, 2026-yil may):

- Hostlar va guruhlar: yaratish, tahrirlash, o'chirish, qidirish, `~/.ssh/config`
  importi.
- Parol yoki shaxsiy kalit bilan SSH ulanishi, server PTY'si, bir vaqtda bir
  nechta sessiya, keep-alive.
- xterm.js'dagi terminal: varaqlar, bufer bo'yicha qidiruv, nusxalash,
  havolalar, shrift sozlamalari.
- TOFU bo'yicha ma'lum hostlar: birinchi ulanishda tasdiqlash, kalit mos
  kelmasa alohida ogohlantirish, boshqaruv sahifasi.
- Sirlar tizim keyring'ida — bazada parollar yo'q.
- Interfeys tillari: uz, ru, en.

<!-- Taqqoslash va reliz havolalari loyiha manzili ma'lum bo'lganda shu yerda
     paydo bo'ladi. Uni oldindan o'ylab topish mumkin emas: reliz tavsifidagi
     noto'g'ri havola yo'qdan battar — odamlar u orqali ketadi va qaytmaydi. -->
