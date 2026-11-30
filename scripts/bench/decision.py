"""Experimental query planning; no corpus, qrels, or hidden judgments are sent.

`rules`: explicit deterministic interpretation. `conservative`: typed model
candidates gated by explicit evidence and a caller-supplied dev threshold.
`template`: conservative interpretation plus deterministic command cleanup.
`semantic`: calibrated model-gated interpretation of explicit time spans.
No model confidence is assumed calibrated; callers must calibrate on development data.
"""
from datetime import datetime, timedelta, timezone
import json
import math
import re
import time
from urllib.parse import urlsplit, urlunsplit
from urllib.request import Request, build_opener, ProxyHandler
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

_KIND_WORDS = {
    'screenshot': ('screenshot','screenshots','لقطة الشاشة','لقطات الشاشة'),
    'image': ('photo','photos','picture','pictures','image','images','صورة','صور'),
    'audio': ('audio','recording','recordings','صوت','تسجيل','التسجيل','تسجيلات'),
    'video': ('video','videos','فيديو','الفيديو'),
    'pdf': ('pdf',),
    'doc': ('document','documents','doc','docx','presentation','presentations','slides','مستند','مستندات','وثيقة','وثائق','عرض تقديمي','عرض تقديمى'),
}
_WRAPPER = re.compile(r'^\s*(?:find|show|search for|look for|اعثر على|دور على|دورلي على|هات|وريني)\s+(?:the\s+|a\s+|an\s+|ال)?', re.I)
_TIME = re.compile(r'\b(last week|previous week|past 7 days|last 7 days|past seven days|last seven days)\b|الأسبوع الماضي|الاسبوع الماضي|الأسبوع اللي فات|الاسبوع اللي فات|اخر ٧ ايام|آخر ٧ أيام|آخر 7 أيام|اخر 7 ايام', re.I)
_MODIFIED = re.compile(r'\b(modified|updated|edited|changed)\b|اتعدل|اتعدلت|معدل|معدلة|تعديل|تحديث|اتحدث|اتحدثت', re.I)
_CREATED = re.compile(r'\b(created|creation|made|taken|captured|recorded)\b|اتعمل|اتعملت|إنشاء|انشاء|اتصورت|اتصور|تصوير|اتسجل|اتسجلت', re.I)
_NEGATION = re.compile(r'\b(?:not|without|except|excluding|exclude|no)\b|(?:مش|ما\s*فيش|مافيش|بدون|غير|عدا|من غير)', re.I)
_STATUS = re.compile(r'\b(?:approved|rejected|pending|draft|final|cancelled|canceled|open|closed)\b|موافق عليه|مرفوض|معلق|مسودة|نهائي|ملغي|مفتوح|مغلق', re.I)
_PROJECT = re.compile(r'\b(?:project|client|customer|case)\b|مشروع|عميل|العميل', re.I)


def _kind_evidence(query):
    """Only a requested target noun directly after an imperative is actionable."""
    match = _WRAPPER.match(query)
    if not match:
        return None
    tail = query[match.end():].lower()
    for kind, words in _KIND_WORDS.items():
        for word in sorted(words, key=len, reverse=True):
            if re.match(re.escape(word) + r'(?:\b|(?=\s|[,:؟?!]|$))', tail):
                # "image of a video" can be a request for an image, but avoid negative type gates.
                if not _NEGATION.search(query[:match.end()]):
                    return kind
    return None


def _time_kind(text):
    x = text.lower()
    return 'rolling_7_days' if ('7' in x or '٧' in x or 'seven' in x) else 'previous_calendar_week'


def _interval(context, kind):
    reference = context.get('reference_now')
    tz = context.get('timezone')
    if not reference or not tz:
        raise ValueError('reference_now and timezone are required for relative dates')
    zone = ZoneInfo(tz)
    dt = datetime.fromisoformat(str(reference).replace('Z','+00:00'))
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=zone)
    else:
        dt = dt.astimezone(zone)
    if kind == 'rolling_7_days':
        start, end = (dt.astimezone(timezone.utc) - timedelta(days=7)).astimezone(zone), dt
    else:
        week_start = context.get('week_start', context.get('weekstart'))
        names = {'monday':0,'tuesday':1,'wednesday':2,'thursday':3,'friday':4,'saturday':5,'sunday':6}
        if isinstance(week_start,str): week_start = names.get(week_start.lower())
        if isinstance(week_start,bool) or not isinstance(week_start,int) or not 0 <= week_start <= 6:
            raise ValueError('weekstart is required (Monday=0 through Sunday=6)')
        midnight = dt.replace(hour=0,minute=0,second=0,microsecond=0)
        end = midnight - timedelta(days=(midnight.weekday()-week_start)%7)
        start = end - timedelta(days=7)
    return {'from':start.isoformat(),'before':end.isoformat()}


def _questions():
    return {
        'target_type': {'type':'choice','instructions':'What kind of file is explicitly requested as the target? If unclear choose unspecified.', 'criteria':{'unspecified':'No unambiguous requested file kind','image':'Photograph or image','screenshot':'Screenshot','audio':'Audio recording','video':'Video','pdf':'PDF file','doc':'Word document, text document, presentation or slides'}},
        'date_field': {'type':'choice','instructions':'Which file timestamp is constrained by the request? Dates describing events or content are unspecified. Choose unspecified unless the file timestamp itself is requested.', 'criteria':{'unspecified':'No clear file timestamp','modified':'File modified or edited time','created':'File creation or creation time','taken':'Photo taken or capture time','recorded':'Audio/video recorded time'}},
        'period': {'type':'choice','instructions':'Interpret the explicitly mentioned period; do not compute dates.', 'criteria':{'unspecified':'No clear period','previous_calendar_week':'Previous calendar week','rolling_7_days':'Rolling previous seven days'}},
        'status': {'type':'choice','instructions':'Which document status is REQUIRED for returned results? Account for negation: excluding approved does not mean approved is required. Choose unspecified when no single positive required status is clear.', 'criteria':{'unspecified':'No explicit status or unclear','approved':'Approved','draft':'Draft','final':'Final','rejected':'Rejected','pending':'Pending'}},
        'project': {'type':'noul','instructions':'Does the user explicitly mention a project or client as a constraint?'},
        'negation': {'type':'noul','instructions':'Does the search request explicitly exclude or negate something?'}
    }


def _call(endpoint, model, query, timeout):
    parts = urlsplit(endpoint)
    if parts.scheme not in ('http','https') or not parts.hostname:
        raise ValueError('endpoint must be HTTP(S)')
    path = parts.path.rstrip('/')
    if not path or path == '/v1': path = '/v1/systemone'
    elif not path.endswith('/systemone'): raise ValueError('endpoint must be a base URL or /v1/systemone')
    url = urlunsplit((parts.scheme,parts.netloc,path,'',''))
    data = {'model':model,'state':query,'questions':_questions()}
    request = Request(url, data=json.dumps(data,ensure_ascii=False).encode('utf-8'), headers={'Content-Type':'application/json'}, method='POST')
    start = time.perf_counter()
    try:
        with build_opener(ProxyHandler({})).open(request,timeout=timeout) as response:
            payload = json.load(response)
    finally:
        elapsed = (time.perf_counter()-start)*1000
    if not isinstance(payload,dict) or not isinstance(payload.get('answers'),dict):
        raise ValueError('invalid systemone response')
    return payload, elapsed


def _choice(answers, name):
    answer = answers.get(name,{})
    if not isinstance(answer,dict): return None, None
    choice = answer.get('choice')
    confidence = answer.get('confidence')
    if not isinstance(choice,str) or not isinstance(confidence,(float,int)) or isinstance(confidence,bool) or not math.isfinite(confidence) or not 0 <= confidence <= 1:
        return None, None
    return choice, float(confidence)


def plan_query(query: str, context: dict, endpoint: str, model: str, strategy: str = 'conservative') -> dict:
    if strategy not in ('rules','conservative','template','semantic'):
        raise ValueError('strategy must be rules, conservative, template, or semantic')
    if not isinstance(query,str) or not query.strip() or not isinstance(context,dict):
        raise ValueError('nonempty query and context object required')
    start = time.perf_counter()
    plan = {'query':query, 'request':{}, 'constraints':{}, 'decisions':[], 'confidence':{}, 'timings':{}, 'unresolved':[], 'protocol':{'strategy':strategy, 'model':None, 'calls':0, 'request_count':0, 'calibration':'uncalibrated; thresholds must come from development data'}}
    kind = _kind_evidence(query)
    if kind:
        plan['request']['kinds'] = [kind]
        plan['decisions'].append({'field':'kinds','value':[kind],'source':'explicit_target_rule'})
    date = _TIME.search(query)
    mod, create = bool(_MODIFIED.search(query)), bool(_CREATED.search(query))
    if date:
        period = _time_kind(date.group())
        if mod and not create:
            try:
                bound = _interval(context,period)
                plan['request']['filters'] = {'version':1,'modified':bound}
                plan['decisions'].append({'field':'modified','value':bound,'period':period,'source':'explicit_time_rule'})
            except (ValueError, ZoneInfoNotFoundError, OverflowError) as exc:
                plan['unresolved'].append({'field':'time','reason':str(exc),'text':date.group()})
        else:
            plan['unresolved'].append({'field':'time','reason':'creation/capture is unsupported' if create and not mod else 'timestamp field ambiguous','text':date.group()})
    elif mod or create:
        plan['unresolved'].append({'field':'time','reason':'timestamp expression unsupported or absent'})
    if _NEGATION.search(query):
        plan['constraints']['negation'] = {'text':query,'supported_as_filter':False}
        plan['unresolved'].append({'field':'negation','reason':'engine has no negation metadata filter'})
    if _STATUS.search(query):
        plan['constraints']['status'] = {'text':_STATUS.search(query).group(),'supported_as_filter':False}
        plan['unresolved'].append({'field':'status','reason':'engine has no status metadata filter'})
    if re.search(r'\b(?:larger|smaller|over|under)\s+\d+(?:\.\d+)?\s*(?:kb|mb|gb|bytes?)\b|(?:أكبر|اصغر|أصغر)\s+من\s+\d+', query, re.I):
        plan['unresolved'].append({'field':'size','reason':'size expression not normalized by this strategy'})
    if re.search(r'\b(?:folder|directory)\b|مجلد|فولدر', query, re.I):
        plan['unresolved'].append({'field':'folder','reason':'folder not resolved to a verified path'})
    if _PROJECT.search(query):
        plan['constraints']['project'] = {'text':query,'supported_as_filter':False}
        plan['unresolved'].append({'field':'project','reason':'project not resolved to a verified folder'})
    if strategy == 'semantic' and 'filters' in plan['request']:
        plan['request'].pop('filters')
        plan['unresolved'].append({'field':'time','reason':'awaiting calibrated semantic field and period decision'})
    if strategy != 'rules':
        plan['protocol']['model'] = model
        threshold = context.get('dev_confidence_threshold')
        if not isinstance(threshold,(int,float)) or isinstance(threshold,bool) or not 0 <= threshold <= 1:
            threshold = None
        plan['protocol']['dev_confidence_threshold'] = threshold
        timeout = context.get('model_timeout_seconds', 30)
        if not isinstance(timeout,(int,float)) or isinstance(timeout,bool) or not math.isfinite(timeout) or timeout <= 0: timeout = 30
        try:
            model_started = time.perf_counter()
            payload, elapsed = _call(endpoint,model,query,min(timeout,180))
            plan['timings']['model_client_ms'] = elapsed
            plan['protocol']['calls'] = 1
            plan['protocol']['request_count'] = 1
            plan['protocol']['usage'] = payload.get('usage')
            plan['protocol']['response_model'] = payload.get('model')
            answers = payload['answers']
            for field in ('target_type','date_field','period','status'):
                value, conf = _choice(answers,field)
                plan['confidence'][field] = conf
                plan['decisions'].append({'field':field,'candidate':value,'confidence':conf,'source':'systemone','applied':False,'reason':'candidate only; explicit rule controls hard filters'})
            for field in ('project','negation'):
                answer = answers.get(field,{})
                value = answer.get('noul') if isinstance(answer,dict) else None
                if isinstance(value,(int,float)) and not isinstance(value,bool) and math.isfinite(value) and 0 <= value <= 1:
                    plan['confidence'][field] = float(value)
                    plan['decisions'].append({'field':field,'candidate_probability':float(value),'source':'systemone','applied':False})
            required_status, status_conf = _choice(answers, 'status')
            if required_status and required_status != 'unspecified':
                plan['constraints']['required_status'] = {'candidate':required_status,'confidence':status_conf,'source':'systemone','supported_as_filter':False,'calibrated':bool(threshold is not None and status_conf is not None and status_conf >= threshold)}
            # Only a development-calibrated threshold may activate a model-proposed
            # type, and only when the same type is literally present in the request.
            candidate, score = _choice(answers, 'target_type')
            if not kind and threshold is not None and score is not None and score >= threshold and candidate in _KIND_WORDS and not _NEGATION.search(query):
                explicit = any(re.search(r'(?<!\w)'+re.escape(word)+r'(?!\w)',query,re.I) for word in _KIND_WORDS[candidate])
                if explicit:
                    plan['request']['kinds'] = [candidate]
                    plan['decisions'].append({'field':'kinds','value':[candidate],'source':'model_with_lexical_evidence','confidence':score,'threshold':threshold})
            # A confident field or period disagreement vetoes the deterministic
            # date filter; it never substitutes creation/capture for modification.
            if threshold is not None and 'filters' in plan['request']:
                date_field, date_score = _choice(answers,'date_field')
                selected_period, period_score = _choice(answers,'period')
                conflict = ((date_score is not None and date_score >= threshold and date_field not in ('modified','unspecified')) or
                            (period_score is not None and period_score >= threshold and selected_period not in (_time_kind(date.group()),'unspecified')))
                if conflict:
                    plan['request'].pop('filters')
                    plan['unresolved'].append({'field':'time','reason':'calibrated model and explicit date interpretation disagree'})
                    plan['decisions'].append({'field':'modified','source':'model_disagreement_veto','applied':False})
            # For semantic planning both field and period must independently
            # clear a development threshold, and the supported literal period
            # must agree. Explicit creation/capture cues cannot become mtime.
            if strategy == 'semantic' and date and not create and threshold is not None:
                date_field, date_score = _choice(answers, 'date_field')
                selected_period, period_score = _choice(answers, 'period')
                if (date_field == 'modified' and date_score is not None and date_score >= threshold and
                    selected_period == _time_kind(date.group()) and period_score is not None and period_score >= threshold):
                    try:
                        bound = _interval(context, selected_period)
                        plan['request']['filters'] = {'version':1,'modified':bound}
                        plan['unresolved'] = [u for u in plan['unresolved'] if not (u.get('field') == 'time' and u.get('reason') in ('awaiting calibrated semantic field and period decision','timestamp field ambiguous'))]
                        plan['decisions'].append({'field':'modified','value':bound,'source':'calibrated_semantic','field_confidence':date_score,'period_confidence':period_score,'period':selected_period})
                    except (ValueError, ZoneInfoNotFoundError, OverflowError) as exc:
                        plan['unresolved'].append({'field':'time','reason':str(exc)})
            # Report disagreement as evidence for false-filter calibration.
        except Exception as exc:
            plan['protocol']['calls'] = 1
            plan['protocol']['request_count'] = 1
            plan['timings']['model_client_ms'] = (time.perf_counter()-model_started)*1000
            plan['unresolved'].append({'field':'model','reason':type(exc).__name__})
    if strategy == 'template':
        match = _WRAPPER.match(query)
        if match and query[match.end():].strip():
            plan['query'] = query[match.end():].strip()
            plan['decisions'].append({'field':'query','source':'command_wrapper_cleanup','value':plan['query']})
    plan['timings']['planner_ms'] = (time.perf_counter()-start)*1000
    return plan
