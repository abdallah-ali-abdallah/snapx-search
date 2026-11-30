"""Localize generated benchmark HTML presentation in place, without touching data.

Usage: python -m scripts.bench.localize target/bench/hard-v2
English query text, model identifiers, links, raw configuration and numeric data
are retained. Safe to run again; already localized files are skipped.
"""
import argparse
from html import escape, unescape
from html.parser import HTMLParser
from pathlib import Path
import re

TRANSLATIONS = {
'Snapx search benchmark':'تقييم البحث في Snapx', 'Snapx benchmark':'تقييم Snapx',
'Frozen selection · held-out results · controlled bilingual corpus':'اختيار مُثبّت · نتائج اختبار محجوب · مجموعة مضبوطة ثنائية اللغة',
'Measured recommendation':'التوصية المستندة إلى القياس', 'Held-out comparison':'المقارنة على الاختبار المحجوب',
'Explore the evidence':'استعرض الأدلة', 'Limits of the evidence':'حدود الأدلة',
'Development leaderboard':'لوحة نتائج التطوير', 'Validation leaderboard':'لوحة نتائج التحقق', 'Held-out leaderboard':'لوحة نتائج الاختبار المحجوب',
'Frozen selection and guardrail':'الاختيار المثبّت وحد الأمان', 'Validation plan':'خطة التحقق', 'Final summary and data':'الملخص النهائي والبيانات',
'Leaderboard method':'طريقة لوحة النتائج', 'Paired comparison method':'طريقة المقارنة المزدوجة', 'Scoring method':'طريقة احتساب النتائج',
'— explored models and thresholds.':'— النماذج والعتبات التي جرى استكشافها.', '— frozen candidate selection.':'— اختيار المرشح المُثبّت.', '— original baseline, native rules, and selected candidate.':'— خط الأساس الأصلي والقواعد في Rust والمرشح المختار.',
'Original hybrid baseline':'خط الأساس الهجين الأصلي','Native rules control':'قواعد Rust للمقارنة','Frozen native candidate':'القواعد مع d3-lite في Rust',
'Hit@1 · higher is better':'الإصابة عند المرتبة الأولى Hit@1 · الأعلى أفضل','Hit@5 · higher is better':'الإصابة ضمن أول 5 نتائج Hit@5 · الأعلى أفضل',
'No-answer false positives · lower is better':'الإجابات الخاطئة للأسئلة بلا إجابة · الأقل أفضل', 'p95 end-to-end latency · lower is better':'زمن الاستجابة الكلي عند المئين 95 · الأقل أفضل',
'System':'النظام','No-answer FP':'إيجابيات كاذبة للأسئلة بلا إجابة','Answerable abstention':'الامتناع عن سؤال قابل للإجابة','p95 latency':'زمن المئين 95',
'Benchmark leaderboard':'لوحة نتائج التقييم','Hit@1 by model and strategy':'الإصابة الأولى حسب النموذج والاستراتيجية','Hit@5 by model and strategy':'الإصابة ضمن أول 5 حسب النموذج والاستراتيجية',
'No-answer false positives and answerable abstentions':'الإيجابيات الكاذبة والامتناع عن الإجابة','No-answer false positive rate':'معدل الإيجابيات الكاذبة للأسئلة بلا إجابة','Answerable false abstention rate':'معدل الامتناع الخاطئ للأسئلة القابلة للإجابة',
'Quality and p95 latency':'الجودة وزمن الاستجابة عند المئين 95','Numbers identify rows below.':'الأرقام تشير إلى صفوف الجدول أدناه.',
'Matched results':'نتائج العينات المتطابقة','Planner diagnostics (posthoc gold)':'تشخيص المخطّط بعد الاختبار وفق المرجع',
'Language, track and persona slices':'النتائج حسب اللغة والمسار ونوع المستخدم','Full data and confidence intervals':'البيانات الكاملة وفترات الثقة','Summary CSV':'ملخص CSV',
'Run and ingestion coverage':'تغطية التشغيل وفهرسة البيانات','Queries':'الاستعلامات','Query':'الاستعلام','ID':'المعرّف','Language':'اللغة','Track':'المسار','Status':'الحالة','Latency ms':'الزمن بالمللي ثانية','Visible hits':'النتائج المعروضة',
'Model':'النموذج','Strategy':'الاستراتيجية','Implementation':'التنفيذ','Threshold':'العتبة','Slice':'الشريحة','Run':'التشغيل','Raw':'البيانات','report':'التقرير',
'Gold + plan':'مرجع ومخطط','Gold modified':'التعديل في المرجع','Predicted modified':'التعديل المتوقّع','Modified precision':'دقة مرشح التعديل','Modified recall':'استرجاع مرشح التعديل','False added':'مرشحات أضيفت خطأ','False added rate':'معدل الإضافات الخاطئة','Exact bounds':'حدود مطابقة','Exact bounds recall':'استرجاع الحدود المطابقة','Gold kinds':'الأنواع في المرجع','Exact kinds':'الأنواع المطابقة','Status candidates':'مرشحات الحالة','Status accuracy':'دقة الحالة','Model errors':'أخطاء النموذج',
'Hard negative@5 ↓':'نتائج سلبية صعبة ضمن 5 ↓','False abstention ↓':'امتناع خاطئ ↓','No-answer FP ↓':'إيجابيات كاذبة ↓','Model calls':'استدعاءات النموذج','Reported input tokens':'رموز الإدخال المبلّغ عنها','Usage records':'سجلات الاستخدام','Fallbacks':'مرات الرجوع','Unknown call counts':'عدد الاستدعاءات غير المعروف','Failed call attempts':'محاولات الاستدعاء الفاشلة','Search errors':'أخطاء البحث','p50 ms':'المئين 50، مللي ثانية','p95 ms':'المئين 95، مللي ثانية',
'Hit@1 Δ [95% CI]':'فرق Hit@1 [فاصل ثقة 95٪]','Hit@5 Δ [95% CI]':'فرق Hit@5 [فاصل ثقة 95٪]',
'Both are lower-is-better and exclude errors; — means unavailable.':'الأقل أفضل لكليهما، ولا تشمل النسب الأخطاء؛ تشير — إلى عدم توفر القيمة.',
'Hit@1':'الإصابة الأولى Hit@1','Hit@5':'الإصابة ضمن 5 Hit@5','Recall@10':'الاسترجاع Recall@10','Precision@5':'الدقة Precision@5','N':'العدد', 'hit@1':'الإصابة الأولى Hit@1','hit@5':'الإصابة ضمن 5 Hit@5','hit@10':'الإصابة ضمن 10 Hit@10','mrr@10':'متوسط الرتبة المعكوسة MRR@10','recall@10':'الاسترجاع Recall@10','ndcg@10':'الجودة المتدرجة nDCG@10','hard_negative@5':'سلبي صعب Hard-negative@5','precision@5':'الدقة Precision@5','localized_hit@5':'إصابة تحديد الموضع @5','window_overlap_hit@5':'تداخل الفترة @5','point_start_hit@5':'دقة نقطة البداية @5','best_tiou@5':'أفضل تقاطع زمني tIoU@5', 'slice':'الشريحة','samples':'العينات','completed':'المكتملة','errors':'الأخطاء','timeouts':'انتهاء المهلة','scored':'العينات المقيمة','ambiguous_samples':'عينات ملتبسة','ambiguous_response_rate':'معدل الاستجابة للملتبس','no_answer_samples':'عينات بلا إجابة','no_answer_false_positive_rate':'معدل الإيجابيات الكاذبة','latency_n':'عينات الزمن','p50_ms':'المئين 50 بالمللي ثانية','p95_ms':'المئين 95 بالمللي ثانية','localized_n':'عينات تحديد الموضع','visible_hits_mean':'متوسط النتائج المعروضة','strong_count_mean':'متوسط النتائج القوية',
'all':'الكل','en':'الإنجليزية','ar':'العربية','text':'نص','image':'صورة','audio':'صوت','video':'فيديو','mixed':'متعدد الوسائط',
'baseline':'خط الأساس','candidate':'المرشح','rules':'القواعد','semantic':'دلالي','select':'اختيار','multimodal':'متعدد الوسائط','strict_verify':'تحقق صارم','rules_select':'قواعد واختيار','rules_select_calibrated':'قواعد واختيار معاير','original hybrid baseline':'خط الأساس الهجين الأصلي', 'rules_select_calibrated':'قواعد واختيار معاير', 'python_prototype (inferred from trace)':'نموذج Python أولي (استُدل عليه من الأثر)', 'rust_serve (inferred from trace)':'تنفيذ Rust أصلي (استُدل عليه من الأثر)', '; strategy:': '؛ الاستراتيجية:', '; threshold: 0.70; binary SHA-256:': '؛ العتبة: 0.70؛ بصمة الملف التنفيذي SHA-256:',
'python_prototype':'نموذج Python أولي','rust_serve':'تنفيذ Rust الأصلي','original native Snapx engine':'محرك Snapx الأصلي','unknown':'غير معروف',
}
LONG = [
('For this benchmark, the frozen native d3-lite-q8 selector', 'في هذا التقييم، يُعدّ مرشح d3-lite-q8 المُثبّت بعتبة 0.70 خياراً واعداً للتفعيل الاختياري. ارتفعت الإصابة الأولى Hit@1 من 43.8٪ إلى 65.0٪ مقارنة بخط الأساس الهجين، وانخفض معدل الإيجابيات الكاذبة للأسئلة بلا إجابة من 100٪ إلى 60٪. ارتفع زمن الاستجابة عند المئين 95 من 11.7 إلى 148.5 مللي ثانية. وبالمقارنة مع القواعد في Rust، ارتفعت الإصابة الأولى من 60.0٪ إلى 65.0٪، وانخفضت الإصابة ضمن أول خمس نتائج من 90.0٪ إلى 86.2٪؛ وتشمل فترات الثقة الصفر. امتنع المرشح عن الإجابة على 5.0٪ من الأسئلة القابلة للإجابة، وكان زمن القواعد في Rust عند المئين 95 هو 13.1 مللي ثانية. هذه نتائج لأعباء اصطناعية وليست ضماناً عاماً للمنتج.'),
('Only matched query/repetition pairs', 'تُقارن أزواج الاستعلامات والتكرارات المتطابقة فقط من المجموعة والتقسيم نفسيهما. تُحسب فترات الثقة بإعادة أخذ عينات من عائلات المصادر 2000 مرة وببذرة 42. الأقل أفضل للنتائج السلبية الصعبة والإيجابيات الكاذبة؛ والأعلى أفضل لمقاييس الجودة الأخرى. تُحتسب عمليات البحث الفاشلة صفراً في مقاييس الاسترجاع الأساسية، ما قد يخفض معدل السلبية الصعبة ظاهرياً. تُقسم Precision@5 على عدد النتائج المعروضة ضمن أول خمس، مع احتساب كل ملف ذي صلة مرة واحدة. تستبعد معدلات الإيجابيات الكاذبة والامتناع الأخطاء. الزمن هو الزمن الكلي المرصود؛ وقد تكون أرقام الرموز جزئية عند غياب سجلات الاستخدام. هذه مقارنة وليست اختياراً آلياً للفائز.'),
('Strict file metrics use grades', 'تستخدم مقاييس الملفات الصارمة درجات الصلة 2 و3 وتحذف التكرارات ضمن أول 10 نتائج؛ ويستخدم nDCG المتدرج كل الدرجات الإيجابية. تُحتسب المحاولات الفاشلة للأسئلة القابلة للإجابة صفراً، وتُعرض أيضاً مقاييس المكتمل فقط. يتطلب تحديد الموضع تقاطعاً على اتحاد لا يقل عن 0.5؛ ويُعرض التداخل وتقارب نقطة البداية كلٌ على حدة. تُستبعد الأسئلة الملتبسة من تقييم الاسترجاع. يشمل الزمن اتصال JSONL ولا تُفرّغ ذاكرات التخزين المؤقت، ولا توجد إعادة محاولة.'),
('Baseline is run 1.', 'التشغيل الأول هو خط الأساس. تعرض فترات الثقة الفرق بين المرشح وخط الأساس؛ وانخفاض معدل النتائج السلبية الصعبة أفضل. قد لا تتوفر بعض المقاييس (—).'),
('Wire filter and kind checks', 'تُقاس المرشحات والأنواع من الطلب المُرسل فقط. تقتصر دقة الحالة على مرشحات النموذج التي ظهرت، بما فيها الحالة غير المحددة؛ وترد فئات الثقة وأعداد العينات في البيانات الكاملة. تُعرض أخطاء النموذج والحالات بلا مرشح بصورة منفصلة.'),
('Controlled synthetic benchmark with', 'تقييم اصطناعي مضبوط يضم 20 عائلة مصادر محجوبة و80 سؤالاً قابلاً للإجابة و40 بلا إجابة و40 ملتبساً؛ ولا يمثل مجموعات الملفات الواقعية.'),
('Confidence intervals resample source families', 'تعيد فترات الثقة أخذ عينات من عائلات المصادر، لا من الأسئلة المستقلة؛ وقد اختير المرشح باستخدام التطوير والتحقق قبل الاختبار.'),
('No-answer and abstention rates exclude errors', 'تستبعد معدلات عدم الإجابة والامتناع الأخطاء؛ وتستند إلى 40 سؤالاً بلا إجابة و80 سؤالاً قابلاً للإجابة على التوالي.'),
('Latency is observed end-to-end', 'زمن الاستجابة مُلاحظ من البداية إلى النهاية في هذه البيئة المحلية، ولا يثبت أداء أعباء عمل أو مستويات تزامن أخرى.'),
('The calibrated selector is experimental', 'الاختيار المعاير تجريبي؛ وقد تؤثر الأدلة غير المعروفة أو غير المدعومة وأخطاء النموذج في السلوك.'),
]

class Localizer(HTMLParser):
    def __init__(self, already=False):
        super().__init__(convert_charrefs=False); self.out=[]; self.stack=[]; self.td=0; self.first=''; self.already=already
    def handle_starttag(self, tag, attrs):
        raw=self.get_starttag_text(); self.stack.append(tag)
        if tag == 'tr': self.td=0; self.first=''
        if tag == 'td': self.td+=1
        if tag == 'html' and not self.already: raw=re.sub(r'lang="[^"]*"', 'lang="ar" dir="rtl"', raw, count=1)
        self.out.append(raw)
        if tag == 'html' and not self.already: self.out.append('<meta name="snapx-ar-localized" content="1"><style>body{direction:rtl;text-align:right}th,td{text-align:right}pre,code{direction:ltr;unicode-bidi:isolate;text-align:left}svg{direction:ltr;unicode-bidi:plaintext}svg text{unicode-bidi:plaintext}.chart-scroll{direction:ltr;text-align:left;overflow-x:auto}table{unicode-bidi:plaintext}@media(max-width:600px){body{margin:0!important}.container{padding:1rem!important}.card{padding:1rem!important}svg{min-width:920px;max-width:none}.chart-scroll{overflow-x:auto}th,td{white-space:nowrap}}</style>')
        if tag == 'svg' and not self.already: self.out.insert(len(self.out)-1,'<div class="chart-scroll">')
    def handle_startendtag(self, tag, attrs): self.out.append(self.get_starttag_text())
    def handle_endtag(self, tag):
        self.out.append('</'+tag+'>')
        if tag == 'svg' and not self.already: self.out.append('</div>')
        if tag in self.stack:
            while self.stack:
                if self.stack.pop()==tag:break
    def handle_data(self, text):
        if any(t in self.stack for t in ('style','script','pre','code')):
            self.out.append(text);return
        stripped=text.strip()
        if self.td == 1 and 'td' in self.stack and stripped: self.first=stripped
        if self.td == 2 and (self.first.startswith(('hq-','q-'))): self.out.append(text);return
        translated=TRANSLATIONS.get(stripped)
        if translated is None:
            translated=next((v for prefix,v in LONG if stripped.startswith(prefix)),None)
        if translated is None:
            translated=translate_dynamic(stripped)
        if translated is None and 'svg' in self.stack and re.match(r'^\d+\.', stripped):
            translated=chart_label(stripped)
        if translated is None:self.out.append(text)
        else:self.out.append(text[:len(text)-len(text.lstrip())]+escape(translated,quote=False)+text[len(text.rstrip()):])
    def handle_entityref(self,name):self.out.append('&'+name+';')
    def handle_charref(self,name):self.out.append('&#'+name+';')
    def handle_comment(self,data):self.out.append('<!--'+data+'-->')
    def handle_decl(self,decl):self.out.append('<!'+decl+'>')


def chart_label(text):
    replacements = {'original hybrid baseline':'خط الأساس الهجين', 'rules_select_calibrated':'قواعد واختيار معاير', 'rules_select':'قواعد واختيار', 'strict_verify':'تحقق صارم', 'multimodal':'متعدد الوسائط', 'semantic':'دلالي', 'select':'اختيار', 'rules':'قواعد', 'prototype':'تجريبي', 'native':'Rust'}
    for key, value in replacements.items():
        text = text.replace(key, value)
    text = re.sub(r'\[(?:pro|prot|proto|protot|prototy)[a-z]*…', '[تجريبي]', text)
    text = re.sub(r'\[(?:na|nat|nati)[a-z]*…', '[Rust]', text)
    return text


def translate_dynamic(text):
    if text.startswith('Benchmark leaderboard — '): return 'لوحة نتائج التقييم — '+{'dev':'التطوير','validation':'التحقق','test':'الاختبار المحجوب'}.get(text.split(' — ')[-1],text.split(' — ')[-1])
    if text.startswith('Candidate versus original baseline:'):
        s=text.replace('Candidate versus original baseline:', 'المرشح مقارنة بخط الأساس الأصلي:').replace('Candidate versus native rules:', 'المرشح مقارنة بالقواعد في Rust:').replace('percentage points','نقطة مئوية').replace('95% CI','فاصل ثقة 95٪').replace(' to ', ' إلى ').replace('Intervals use paired source-family bootstrap (2,000 draws, seed 42).','تُحسب الفترات بإعادة أخذ عينات مزدوجة من عائلات المصادر 2000 مرة وببذرة 42.')
        return s
    if text.startswith('The selection was frozen before the held-out run.'):
        return text.replace('The selection was frozen before the held-out run.', 'ثُبّت الاختيار قبل الاختبار المحجوب.').replace('Model:', 'النموذج:').replace('strategy:', 'الاستراتيجية:').replace('threshold:', 'العتبة:').replace('binary SHA-256:', 'بصمة الملف التنفيذي SHA-256:')
    tags={'ambiguous_version':'نسخة ملتبسة','hearing_only':'سمعي فقط','literal_last_week_confounder':'التباس عبارة الأسبوع الماضي','missing_approval_signer':'توقيع اعتماد مفقود','missing_bank_account':'حساب بنكي مفقود','missing_checksum':'بصمة تحقق مفقودة','missing_document_password':'كلمة مرور مفقودة','missing_email_address':'بريد إلكتروني مفقود','missing_passport_number':'رقم جواز مفقود','missing_phone_number':'رقم هاتف مفقود','missing_ticket_id':'رقم تذكرة مفقود','no_answer':'بلا إجابة','programmer_work':'عمل برمجي','relative_modified_date':'تاريخ تعديل نسبي','scenario_split':'تقسيم السيناريوهات','silent_video':'فيديو صامت','synthetic-controlled':'اصطناعي مضبوط','synthetic_speech':'كلام اصطناعي','version_conflict':'تعارض النسخ','visual_only':'مرئي فقط'}
    if text.startswith('وسم: '):
        value=text.split(': ',1)[1]
        return 'وسم: '+tags[value] if value in tags else None
    if text.startswith(('language:', 'track:', 'persona:', 'cache_condition:', 'tag:')):
        dims={**tags,'language':'اللغة','track':'المسار','persona':'نوع المستخدم','cache_condition':'حالة الذاكرة','tag':'وسم','developer':'مطور','everyday':'يومي','first_seen':'أول مرة','repeated_input':'إدخال مكرر','hard_negative':'سلبي صعب','egyptian_arabic':'عربية مصرية','code_switch':'مزج اللغات'}
        return ' | '.join(': '.join(dims.get(x,TRANSLATIONS.get(x,x)) for x in piece.split(':',1)) for piece in text.split('|'))
    if text.startswith('المكتمل فقط: '):
        value=text.split(': ',1)[1]
        return 'المكتمل فقط: '+TRANSLATIONS[value] if value in TRANSLATIONS else None
    if text.startswith('completed_only_'): return 'المكتمل فقط: '+TRANSLATIONS.get(text[15:],text[15:])
    return None


ARCHITECTURE = """<section class="card" id="snapx-architecture-ar"><h2>كيف يعمل البحث والاختيار؟</h2><p>تُحسب تضمينات الملفات عند الفهرسة. عند البحث، يطبّق النظام قواعد محددة للنوع وتاريخ التعديل، ويتقاطع ما تقترحه مع المرشحات الصريحة للمستخدم. يُستخدم الاستعلام الأصلي في البحث الهجين الذي يجمع التضمين مع البحث النصي؛ وتحتفظ ذاكرة استعلامات التضمين بما يصل إلى 256 مدخلاً.</p><p>يستقبل نموذج القرار الأصلي d3-lite-q8 نص الفهرس الفعلي أو نص OCR وبيانات التعديل لما يصل إلى خمس نتائج. يختار نتيجة واحدة أو «لا شيء». عند ثقة لا تقل عن 0.70 تُقدّم النتيجة المختارة؛ أما اختيار «لا شيء» الواثق فيُفرغ النتائج الأساسية ويحتفظ بالنتائج غير المتحقق منها في unverified_hits. عند انخفاض الثقة أو غيابها، أو فشل الاتصال، أو عدم وجود نص مفهرس، يبقى الترتيب السابق.</p><p>المرشح النهائي يستخدم أدلة نصية؛ وكان التحقق المباشر من الصوت والصورة تجربة تطوير منفصلة. لا تفترض هذه الآلية فهرسة إحداثيات GPS أو وقت الالتقاط أو وقت الإنشاء.</p></section>"""


def localize(path):
    original=path.read_text(encoding='utf-8')
    already='snapx-ar-localized' in original
    parser=Localizer(already=already);parser.feed(original);parser.close();result=''.join(parser.out)
    result = result.replace('svg text{unicode-bidi:plaintext}table{unicode-bidi:plaintext}', 'svg text{unicode-bidi:plaintext}.chart-scroll{direction:ltr;text-align:left;overflow-x:auto}table{unicode-bidi:plaintext}')
    result = result.replace('svg{min-width:680px;max-width:none}', 'svg{min-width:920px;max-width:none}')
    result = result.replace('مجموعة المقارنة: القواعد في Rust', 'قواعد Rust للمقارنة').replace('مجموعة المقارنة: القواعد الأصلية', 'قواعد Rust للمقارنة').replace('المرشح الأصلي المُثبّت', 'القواعد مع d3-lite في Rust').replace('المرشح الأصلي d3-lite-q8', 'مرشح d3-lite-q8').replace('القواعد الأصلية', 'القواعد في Rust').replace('[أصلي]', '[Rust]')
    if 'snapx-rtl-table-fix' not in result:
        result = result.replace('</style>', '</style><style id="snapx-rtl-table-fix">html[dir="rtl"] th,html[dir="rtl"] td{text-align:start}</style>', 1)
    if path.name == 'index.html' and 'snapx-architecture-ar' not in result:
        result=result.replace('</main>', ARCHITECTURE+'</main>')
    if path.name == 'index.html' and 'snapx-pipeline-visual' not in result and 'snapx-architecture-ar' in result:
        diagram = '<div id="snapx-pipeline-visual" style="display:flex;flex-wrap:wrap;gap:.5rem;align-items:center;margin:1.2rem 0"><span style="background:#edf3f8;padding:.7rem;border-radius:.5rem">١. الاستعلام الأصلي والمرشحات</span><span aria-hidden="true">←</span><span style="background:#e5f3f1;padding:.7rem;border-radius:.5rem">٢. بحث هجين: تضمين + نص</span><span aria-hidden="true">←</span><span style="background:#fff2df;padding:.7rem;border-radius:.5rem">٣. أدلة أفضل ٥ نتائج</span><span aria-hidden="true">←</span><span style="background:#f1eafb;padding:.7rem;border-radius:.5rem">٤. اختيار بمعيار الثقة 0.70</span></div>'
        result = result.replace('<h2>كيف يعمل البحث والاختيار؟</h2>', '<h2>كيف يعمل البحث والاختيار؟</h2>'+diagram)
    if result != original:
        path.write_text(result,encoding='utf-8');return True
    return False


def main():
    ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('root',type=Path);args=ap.parse_args()
    files=[args.root/'index.html',*args.root.glob('**/leaderboard.html'),*args.root.glob('**/report.html'),*args.root.glob('**/compare.html'),*args.root.glob('**/comparison.html')]
    count=sum(localize(p) for p in files if p.is_file());print(f'Localized {count} HTML files')

if __name__=='__main__':main()
