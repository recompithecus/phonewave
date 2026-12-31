from PIL import Image
from pathlib import Path
import sys, hashlib
p=Path(sys.argv[1])/sys.argv[2]
import random
im=Image.frombytes('RGB',(768,512),random.Random(sys.argv[2]).randbytes(768*512*3))
e=Image.Exif()
e[0x132]='2026:01:02 03:04:05'
e[0x8769]={0x9003:e[0x132],0xa002:768,0xa003:512,0x9000:b'0232'}
im.save(p,exif=e)
a=Image.open(p);a.load();d=a.getexif().get_ifd(0x8769)
assert a.mode=='RGB' and a.size==(d[0xa002],d[0xa003])==(768,512) and d[0x9003]==e[0x132]
assert 65536 < p.stat().st_size < 524288
print('FIXTURE',p.name,len(p.read_bytes()),hashlib.sha256(p.read_bytes()).hexdigest(),a.mode,a.size,d)
