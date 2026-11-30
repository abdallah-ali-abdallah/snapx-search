import json
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread
from scripts.bench.decision import plan_query


class Stub(BaseHTTPRequestHandler):
    bodies = []
    field_choice = 'modified'
    def log_message(self, *args): pass
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.bodies.append((self.path,body))
        ans = {'target_type':{'type':'choice','choice':'video','confidence':.93},
               'date_field':{'type':'choice','choice':self.field_choice,'confidence':.92},
               'period':{'type':'choice','choice':'previous_calendar_week','confidence':.91},
               'status':{'type':'choice','choice':'unspecified','confidence':.8},
               'project':{'type':'noul','noul':.1},'negation':{'type':'noul','noul':.9}}
        self.send_response(200); self.end_headers()
        self.wfile.write(json.dumps({'answers':ans,'usage':{'input_tokens':100,'output_tokens':0}}).encode())


class DecisionTests(unittest.TestCase):
    def setUp(self):
        self.s = HTTPServer(('127.0.0.1',0),Stub)
        Thread(target=self.s.serve_forever,daemon=True).start()
        self.url='http://127.0.0.1:'+str(self.s.server_port)
        self.context={'reference_now':'2024-05-15T12:00:00+03:00','timezone':'Africa/Cairo','weekstart':'monday'}
        Stub.bodies=[]
        Stub.field_choice='modified'
    def tearDown(self):
        self.s.shutdown(); self.s.server_close()
    def test_date_field_and_calendar(self):
        x=plan_query('Find video modified last week',self.context,'','',strategy='rules')
        self.assertEqual(x['request']['kinds'],['video'])
        self.assertEqual(x['request']['filters']['modified'],{'from':'2024-05-06T00:00:00+03:00','before':'2024-05-13T00:00:00+03:00'})
        y=plan_query('Find video created last week',self.context,'','',strategy='rules')
        self.assertNotIn('filters',y['request']); self.assertTrue(y['unresolved'])
    def test_explicit_model_request_and_uncalibrated_gating(self):
        x=plan_query('Can you get video clips?',self.context,self.url,'test',strategy='conservative')
        self.assertNotIn('kinds',x['request'])
        path, body = Stub.bodies[0]
        self.assertEqual(path,'/v1/systemone'); self.assertEqual(body['model'],'test'); self.assertEqual(body['state'],'Can you get video clips?')
        self.assertNotIn('context',body); self.assertGreaterEqual(x['timings']['model_client_ms'],0)
        ctx={**self.context,'dev_confidence_threshold':.9}
        self.assertEqual(plan_query('Can you get video clips?',ctx,self.url,'test')['request']['kinds'],['video'])
        self.assertNotIn('kinds',plan_query('Can you get video but not audio?',ctx,self.url,'test')['request'])
    def test_cleanup_preserves_negation_and_model_failure(self):
        x=plan_query('Find video without speech',self.context,'http://127.0.0.1:1','test',strategy='template')
        self.assertEqual(x['query'],'video without speech'); self.assertIn('negation',x['constraints']); self.assertTrue(any(r['field']=='model' for r in x['unresolved']))
    def test_semantic_field_and_period_with_week_start(self):
        ctx = {'reference_now':'2024-05-15T12:00:00+03:00','timezone':'Africa/Cairo','week_start':'monday','dev_confidence_threshold':.9}
        q = 'هات المستند اللي عدّلته الأسبوع اللي فات'
        self.assertNotIn('filters',plan_query(q,ctx,'','',strategy='rules')['request'])
        planned = plan_query(q,ctx,self.url,'test',strategy='semantic')
        self.assertEqual(planned['request']['filters']['modified']['from'],'2024-05-06T00:00:00+03:00')
        self.assertEqual(planned['protocol']['request_count'],1)
        self.assertEqual(planned['request']['kinds'],['doc'])
        Stub.field_choice='unspecified'
        content = plan_query('Find document modified report about events last week',ctx,self.url,'test',strategy='semantic')
        self.assertNotIn('filters',content['request'])
        self.assertTrue(any(x['field']=='time' for x in content['unresolved']))

    def test_created_never_becomes_modified(self):
        ctx = {**self.context,'dev_confidence_threshold':.9}
        x=plan_query('Find document created last week',ctx,self.url,'test',strategy='semantic')
        self.assertNotIn('filters',x['request'])

    def test_time_missing_context_stays_unresolved(self):
        x=plan_query('Find video modified last week',{},'','',strategy='rules')
        self.assertNotIn('filters',x['request']); self.assertTrue(x['unresolved'])
