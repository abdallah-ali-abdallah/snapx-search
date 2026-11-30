# Reproducible isolated benchmark fixture; never writes the user's production index.
# Run from the repository root. Set SNAPX_COMPARISON_DIR to override the output location.
from pathlib import Path
import os
REPO = Path(__file__).resolve().parents[3]
BASE = Path(os.environ.get('SNAPX_COMPARISON_DIR', str(REPO / 'target/bench/name-filter-comparison/work'))).resolve()
import json
root=BASE / 'name-corpus'
root.mkdir(parents=True,exist_ok=True)
groups = int(os.environ.get('SNAPX_NAME_GROUPS', '80'))
for d in range(groups):
 p=root / f'archive_{d:02d}';p.mkdir(exist_ok=True)
 for i in range(100): (p / f'item_{d:02d}_{i:03d}.txt').touch()
files=['Quarterly-Financial-Report-2025.txt','passport-renewal-documents.pdf','family-vacation-itinerary.txt','فاتورة الكهرباء ٢٠٢٥.txt','تقرير المبيعات النهائي.txt','مواعيد الدكتور احمد.txt','engineering-design-proposal.txt','health-insurance-policy.pdf']
dirs=['Travel Plans 2026','Tax Receipts 2025','Client Contracts','مستندات السفر','فواتير الكهرباء','مشروع الشركة النهائي','Empty Notebook','الصحة والعلاج']
for x in files: (root/x).touch()
for x in dirs: (root/x).mkdir(exist_ok=True)
cases=[('Quarterly Financial Report 2025',files[0],'file_exact'),('passport renewal documents',files[1],'file_exact'),('family vacation itenerary',files[2],'file_typo'),('enginering design proposal',files[6],'file_typo'),('فاتورة الكهرباء ٢٠٢٥',files[3],'file_ar'),('تقرير المبيعات النهائي',files[4],'file_ar'),('مواعيد الدكتور احمد',files[5],'file_ar'),('health insurance polciy',files[7],'file_typo'),('Travel Plans 2026',dirs[0],'folder_exact'),('Tax Receipts 2025',dirs[1],'folder_exact'),('Client Contrats',dirs[2],'folder_typo'),('Travel Plnas 2026',dirs[0],'folder_typo'),('مستندات السفر',dirs[3],'folder_ar'),('فواتير الكهرباء',dirs[4],'folder_ar'),('مشروع الشركة النهائي',dirs[5],'folder_ar'),('الصحة والعلاج',dirs[7],'folder_ar'),('Empty Notebook',dirs[6],'folder_empty'),('xylophonequartzfractal',None,'negative'),('فيلسوفانقرضمجهول',None,'negative')]
(root.parent/'name-cases.json').write_text(json.dumps([{'query':q,'expected':str(root/x) if x else None,'class':c} for q,x,c in cases],ensure_ascii=False,indent=2))
print(f'{groups*100+len(files)} files; {groups+len(dirs)} folders; {len(cases)} queries')
