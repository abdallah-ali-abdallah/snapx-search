"""Hand-curated fictional scenario families for the hard bilingual suite.

Each row is a different event or work item; alternate source versions conflict
on concrete values. Arabic source content and questions are Egyptian colloquial.
No field below contains an answer to the signature/author question.
"""
# Each pipe-separated row: subject EN | subject AR | older fact EN | older fact AR | newer fact EN | newer fact AR
ROWS = [
# 12 household documents
"grocery delivery|طلب البقالة|delivery Thursday evening; no oat milk|التوصيل الخميس بالليل، ومفيش لبن شوفان|delivery Friday morning; add oat milk|التوصيل الجمعة الصبح، وضيف لبن شوفان",
"dentist appointment|ميعاد الدكتور الأسنان|appointment Tuesday at 10:00|الميعاد التلات الساعة عشرة|appointment Wednesday at 11:30|الميعاد الأربعاء الساعة حداشر ونص",
"apartment lease renewal|تجديد عقد الشقة|rent 5,000 pounds, no parking space|الإيجار خمسة آلاف جنيه ومن غير مكان ركنة|rent 5,300 pounds including parking|الإيجار خمسة آلاف وتلتمية والركنة داخلة",
"electricity bill dispute|اعتراض فاتورة الكهرباء|meter reading 2460, complaint pending|قراءة العداد ٢٤٦٠ والشكوى لسه معلقة|meter reading 2420, complaint resolved|قراءة العداد ٢٤٢٠ والشكوى اتحلت",
"school bus pickup|ميعاد أتوبيس المدرسة|pickup at 7:10 from east gate|الركوب سبعة وعشرة من البوابة الشرقية|pickup at 7:25 from west gate|الركوب سبعة وخمسة وعشرين من البوابة الغربية",
"pharmacy prescription|روشتة الصيدلية|take one tablet after breakfast|قرص واحد بعد الفطار|take one tablet after dinner|قرص واحد بعد العشا",
"home internet repair|تصليح نت البيت|technician visit Monday before noon|الفني هييجي الاتنين قبل الضهر|technician visit Thursday after noon|الفني هييجي الخميس بعد الضهر",
"car insurance renewal|تجديد تأمين العربية|policy excludes windshield damage|الوثيقة مش بتغطي كسر الزجاج الأمامي|policy includes windshield damage|الوثيقة بتغطي كسر الزجاج الأمامي",
"cat boarding reservation|حجز إقامة القطة|drop off on 4 December|التسليم يوم أربعة ديسمبر|drop off on 5 December|التسليم يوم خمسة ديسمبر",
"birthday cake order|طلب تورتة عيد الميلاد|chocolate cake without nuts|تورتة شوكولاتة من غير مكسرات|vanilla cake without nuts|تورتة فانيليا من غير مكسرات",
"washing machine warranty|ضمان الغسالة|service ticket rejected, receipt missing|طلب الصيانة مرفوض عشان الفاتورة ناقصة|service ticket accepted, receipt attached|طلب الصيانة اتقبل والفاتورة مرفقة",
"family train tickets|تذاكر القطر للعيلة|two seats in carriage 3|كرسيين في العربية تلاتة|two seats in carriage 5|كرسيين في العربية خمسة",
# 12 image records
"airport shuttle booking|حجز باص المطار|pickup terminal 1 at 6:40|الاستلام من مبنى واحد الساعة ستة وأربعين دقيقة|pickup terminal 2 at 6:20|الاستلام من مبنى اتنين الساعة ستة وعشرين دقيقة",
"concert entry pass|تصريح دخول الحفلة|entry through blue gate, standing section|الدخول من البوابة الزرقا والوقوف|entry through red gate, seated section|الدخول من البوابة الحمرا والأماكن جلوس",
"hotel check-in note|تعليمات دخول الفندق|check in at 3 PM; breakfast excluded|الدخول الساعة تلاتة والفطار مش شامل|check in at 2 PM; breakfast included|الدخول الساعة اتنين والفطار شامل",
"parcel locker collection|استلام الطرد من الخزانة|locker 18 at north entrance|الخزانة ١٨ عند المدخل الشمالي|locker 21 at south entrance|الخزانة ٢١ عند المدخل الجنوبي",
"visa appointment confirmation|تأكيد ميعاد الفيزا|appointment on 8 December at window 4|الميعاد تمانية ديسمبر عند شباك أربعة|appointment on 9 December at window 6|الميعاد تسعة ديسمبر عند شباك ستة",
"restaurant reservation|حجز المطعم|table for four at 8 PM indoors|ترابيزة لأربعة الساعة تمانية جوه|table for six at 7 PM outside|ترابيزة لستة الساعة سبعة بره",
"package return label|ملصق إرجاع الشحنة|return to warehouse A by courier|الإرجاع لمخزن ألف عن طريق مندوب|return to warehouse B at pickup point|الإرجاع لمخزن باء في نقطة الاستلام",
"parking permit|تصريح الركنة|zone C, valid until 20 December|منطقة سي وصالح لحد عشرين ديسمبر|zone D, valid until 30 December|منطقة دي وصالح لحد تلاتين ديسمبر",
"community pool schedule|مواعيد حمام السباحة|women's session Saturday morning|ميعاد السيدات السبت الصبح|women's session Sunday afternoon|ميعاد السيدات الأحد بعد الضهر",
"museum ticket QR notice|تعليمات تذكرة المتحف|entry before noon, photography prohibited|الدخول قبل الضهر والتصوير ممنوع|entry after noon, photography allowed|الدخول بعد الضهر والتصوير مسموح",
"passport pickup receipt|إيصال استلام الباسبور|pickup office Downtown, counter 2|الاستلام من مكتب وسط البلد شباك اتنين|pickup office Garden City, counter 5|الاستلام من مكتب جاردن سيتي شباك خمسة",
"flight baggage allowance|وزن شنط الطيران|one checked bag of 20 kilos|شنطة شحن واحدة عشرين كيلو|two checked bags of 23 kilos each|شنطتين شحن كل واحدة تلاتة وعشرين كيلو",
# 12 audio work and everyday calls
"landlord plumbing call|مكالمة السباكة مع صاحب الشقة|plumber coming Friday, tenant pays|السباك جاي الجمعة والمستأجر هيدفع|plumber coming Saturday, landlord pays|السباك جاي السبت وصاحب الشقة هيدفع",
"clinic callback|مكالمة متابعة العيادة|test results ready Monday, call reception|نتيجة التحاليل جاهزة الاتنين وكلم الاستقبال|test results ready Tuesday, use patient portal|النتيجة جاهزة التلات وهتلاقيها على بوابة المرضى",
"catering order call|مكالمة طلب الأكل|thirty vegetarian meals, no dessert|تلاتين وجبة نباتي من غير حلويات|thirty vegetarian meals with dessert|تلاتين وجبة نباتي ومعاها حلويات",
"mobile plan call|مكالمة باقة الموبايل|ten gigabytes for one month|عشرة جيجا لمدة شهر|twenty gigabytes for one month|عشرين جيجا لمدة شهر",
"moving van call|مكالمة عربية النقل|van arrives at 9 AM, one mover|العربية هتوصل تسعة الصبح ومعاها عامل واحد|van arrives at 8 AM, two movers|العربية هتوصل تمانية الصبح ومعاها عاملين",
"school meeting message|رسالة اجتماع المدرسة|parents meeting in classroom 6|اجتماع أولياء الأمور في فصل ستة|parents meeting in the library|اجتماع أولياء الأمور في المكتبة",
"bank card replacement|طلب بدل فاقد الكارت|collect card at branch on Tuesday|استلام الكارت من الفرع يوم التلات|card delivered home on Wednesday|الكارت هيوصل البيت الأربعاء",
"roof leak inspection|معاينة تسريب السطح|inspection postponed because of rain|المعاينة اتأجلت بسبب المطر|inspection confirmed despite rain|المعاينة اتأكدت رغم المطر",
"client kickoff call|مكالمة بداية مشروع العميل|kickoff remote at 4 PM, Farah attending|الاجتماع أونلاين الساعة أربعة وفرح هتحضر|kickoff in office at 3 PM, Farah absent|الاجتماع في المكتب الساعة تلاتة وفرح مش هتحضر",
"team on-call handover|تسليم نبطشية الفريق|Omar covers Friday and Sara covers Saturday|عمر ماسك الجمعة وسارة السبت|Sara covers Friday and Omar covers Saturday|سارة ماسكة الجمعة وعمر السبت",
"printer maintenance call|مكالمة صيانة الطابعة|replacement toner arrives Monday|التونر البديل هيوصل الاتنين|replacement toner arrives Wednesday|التونر البديل هيوصل الأربعاء",
"wedding photographer call|مكالمة مصور الفرح|photographer arrives at 5 PM, no album|المصور هيوصل خمسة ومفيش ألبوم|photographer arrives at 4 PM, album included|المصور هيوصل أربعة والألبوم شامل",
# 12 video developer diagnostics
"checkout timeout incident|عطل تايم آوت الدفع|production timeout affects version 2.4|التايم آوت في البرودكشن بيأثر على إصدار ٢٫٤|production timeout fixed in version 2.5|التايم آوت في البرودكشن اتحل في إصدار ٢٫٥",
"payment retry deployment|نشر إعادة محاولة الدفع|retry flag disabled in staging|فلاج إعادة المحاولة مقفول في الستيجينج|retry flag enabled in production|فلاج إعادة المحاولة شغال في البرودكشن",
"search indexing failure|فشل فهرسة البحث|index worker crashes on PDF input|عامل الفهرسة بيقع مع ملفات بي دي إف|index worker recovers after PDF parser update|عامل الفهرسة اشتغل بعد تحديث قارئ بي دي إف",
"database migration rollout|نشر تعديل قاعدة البيانات|migration 042 blocked by a lock|مايجريشن ٠٤٢ واقف بسبب لوك|migration 042 completed after lock release|مايجريشن ٠٤٢ خلص بعد فك اللوك",
"login rate limit alert|تنبيه حدود طلبات تسجيل الدخول|alert threshold 50 requests per minute|حد التنبيه خمسين طلب في الدقيقة|alert threshold 80 requests per minute|حد التنبيه تمانين طلب في الدقيقة",
"cache eviction investigation|تحقيق حذف الكاش|cache policy is FIFO in cluster blue|سياسة الكاش في كلاستر بلو هي فيفو|cache policy is LRU in cluster blue|سياسة الكاش في كلاستر بلو هي إل آر يو",
"webhook delivery bug|مشكلة إرسال الويبهوك|webhook retries stop after one failure|محاولات الويبهوك بتقف بعد أول فشل|webhook retries continue after one failure|محاولات الويبهوك بتكمل بعد أول فشل",
"mobile crash dashboard|لوحة أعطال تطبيق الموبايل|Android build 41 crashes on launch|نسخة أندرويد ٤١ بتقع أول ما تفتح|Android build 42 launches successfully|نسخة أندرويد ٤٢ بتفتح بنجاح",
"API latency dashboard|لوحة زمن استجابة الـ API|p95 latency is 900 milliseconds in eu-west|زمن بي ٩٥ تسعمية ملي ثانية في منطقة أوروبا الغربية|p95 latency is 450 milliseconds in eu-west|زمن بي ٩٥ ربعمية وخمسين ملي ثانية في منطقة أوروبا الغربية",
"queue backlog incident|عطل تراكم الطابور|queue backlog is 8,000 jobs, consumer paused|الطابور فيه تمان تلاف مهمة والكونسيومر واقف|queue backlog is 800 jobs, consumer running|الطابور فيه تمنمية مهمة والكونسيومر شغال",
"object storage permissions|صلاحيات تخزين الملفات|uploads denied for service account ingest|الرفع مرفوض لحساب خدمة إنجست|uploads allowed for service account ingest|الرفع مسموح لحساب خدمة إنجست",
"billing export failure|فشل تصدير الفواتير|CSV export fails for account Delta|تصدير سي إس في بيفشل لحساب دلتا|CSV export succeeds for account Delta|تصدير سي إس في بيشتغل لحساب دلتا",
# 12 mixed developer and workplace records
"Atlas release checklist|قائمة إصدار أطلس|release candidate 6 blocked by failing tests|نسخة الإصدار التجريبية ستة واقفة بسبب فشل الاختبارات|release candidate 7 approved after tests pass|نسخة الإصدار التجريبية سبعة اتوافقت بعد نجاح الاختبارات",
"Orion API pull request|مراجعة كود أورايون API|PR 184 requests changes to authentication|المراجعة ١٨٤ طالبة تعديلات على المصادقة|PR 184 approved with authentication changes|المراجعة ١٨٤ اتوافقت بعد تعديلات المصادقة",
"Nimbus deployment runbook|دليل نشر نيمبوس|restart workers before draining traffic|أعد تشغيل العمال قبل تحويل الترافيك|drain traffic before restarting workers|حوّل الترافيك قبل إعادة تشغيل العمال",
"Harbor incident retrospective|مراجعة حادث هاربور|root cause identified as DNS cache|سبب العطل كان كاش الـ DNS|root cause identified as expired certificate|سبب العطل كان شهادة منتهية",
"Cedar database design|تصميم قاعدة بيانات سيدر|user records stored in one shared table|بيانات المستخدمين في جدول مشترك واحد|user records stored in per-tenant tables|بيانات المستخدمين في جداول منفصلة لكل عميل",
"Lumen feature flag plan|خطة فلاج ميزة لومين|enable flag for internal users only|شغّل الفلاج للمستخدمين الداخليين بس|enable flag for internal users and beta users|شغّل الفلاج للمستخدمين الداخليين ومستخدمي البيتا",
"Delta client proposal|عرض عميل دلتا|draft proposes a six-week delivery|المسودة بتقترح التسليم في ست أسابيع|final proposal promises eight-week delivery|العرض النهائي بيوعد بالتسليم في تمان أسابيع",
"Orchid observability budget|ميزانية مراقبة أوركيد|retain traces for seven days|الاحتفاظ بالـ traces لمدة سبع أيام|retain traces for fourteen days|الاحتفاظ بالـ traces لمدة أربعتاشر يوم",
"Cobalt security review|مراجعة أمان كوبالت|review blocks rollout until token rotation|المراجعة بتوقف النشر لحد تدوير التوكن|review permits rollout after token rotation|المراجعة بتسمح بالنشر بعد تدوير التوكن",
"Maple CI failure|فشل اختبارات مابل CI|integration tests fail on Python 3.11|اختبارات التكامل بتفشل على بايثون ٣٫١١|integration tests pass on Python 3.12|اختبارات التكامل بتنجح على بايثون ٣٫١٢",
"Saffron ownership handoff|تسليم مسؤولية سافرون|Mona owns frontend and Ali owns backend|منى مسؤولة عن الفرونت وعلي عن الباك|Ali owns frontend and Mona owns backend|علي مسؤول عن الفرونت ومنى عن الباك",
"Pine backup recovery drill|تجربة استرجاع نسخة باين|restore from snapshot takes 50 minutes|الاسترجاع من السناب شوت بياخد خمسين دقيقة|restore from snapshot takes 25 minutes|الاسترجاع من السناب شوت بياخد خمسة وعشرين دقيقة",
]

SCENARIOS = [tuple(row.split('|')) for row in ROWS]
assert len(SCENARIOS) == 60 and all(len(row) == 6 for row in SCENARIOS)
