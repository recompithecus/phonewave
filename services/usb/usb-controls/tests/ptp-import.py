"""Import the only advertised synthetic photo via the guest libgphoto2 client."""
import ctypes as c
from pathlib import Path
g=c.CDLL('/gp.so')
V=c.c_void_p
S=c.c_char_p

def call(name,*args):
    rc=getattr(g,'gp_'+name)(*args)
    if rc<0:raise RuntimeError(name,rc)
    return rc

def new(name):
    ptr=V();call(name+'_new',c.byref(ptr));return ptr
cam=new('camera')
call('camera_init',cam,None)
files=[]
def walk(folder):
    assert len(folder)<100
    for kind in ['folders','files']:
        lst=new('list');call('camera_folder_list_'+kind,cam,folder,lst,None)
        for i in range(call('list_count',lst)):
            p=S();call('list_get_name',lst,i,c.byref(p));name=p.value
            path=folder.rstrip(b'/')+b'/'+name
            print('GP',kind,path)
            if kind=='folders':walk(path)
            else:files.append((folder,name))
        call('list_free',lst)
walk(b'/')
[(folder,name)]=files
assert name.lower().endswith(b".jpg")
f=new('file');call('camera_file_get',cam,folder,name,1,f,None)
data=V();size=c.c_ulong();call('file_get_data_and_size',f,c.byref(data),c.byref(size))
Path('/download').write_bytes(c.string_at(data,size.value));print('GP download',size.value)
call('file_free',f);call('camera_exit',cam,None);call('camera_free',cam)
