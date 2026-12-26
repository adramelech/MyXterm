# notices.py <work folder> <server.map> <compile_commands.json> <out file>: the notices of what the linker really put in. Ends with 1 when a part has no text.
import re,sys,json,os,glob,subprocess
W,M,CC,OUT=sys.argv[1:5]; S=W+'/src'; L='/usr/share/licenses'
def version(p): return subprocess.run(['rpm','-q','--qf','%{VERSION}',p],check=True,capture_output=True,text=True).stdout
tools=subprocess.run("rpm -qa --qf '%{NAME} %{VERSION}-%{RELEASE}.%{ARCH}\\n' 'ucrt64-*' 'mingw-*' meson ninja-build xkbcomp | sort",shell=True,check=True,capture_output=True,text=True).stdout
assert 'ucrt64-gcc ' in tools
P=[ # library in the map -> name, texts
 (r'/libpixman-1\.a$','pixman 0.46.4',[S+'/pixman-0.46.4/COPYING']),
 (r'/libXfont2\.a$','libXfont2 2.0.10 (with the built-in fonts "fixed" and "cursor")',[S+'/libXfont2-2.0.10/COPYING']),
 (r'/libxcb(-composite|-shm)?\.a$','libxcb 1.17.0',[S+'/libxcb-1.17.0/COPYING']),
 (r'/libxcb-util\.a$','xcb-util 0.4.1',[S+'/xcb-util-0.4.1/COPYING']),
 (r'/libxcb-image\.a$','xcb-util-image 0.4.1',[S+'/xcb-util-image-0.4.1/COPYING']),
 (r'/libxcb-(ewmh|icccm)\.a$','xcb-util-wm 0.4.2',[S+'/xcb-util-wm-0.4.2/COPYING']),
 (r'/libz\.a$','zlib '+version('ucrt64-zlib-static'),['zlib.h']),
 (r'/libpthread\.a$','winpthreads (mingw-w64 '+version('ucrt64-winpthreads-static')+')',[L+'/ucrt64-winpthreads/COPYING']),
 (r'/libgcc(_eh)?\.a$|/gcc/.*/crt\w+\.o$','gcc runtime '+version('ucrt64-gcc')+' (GPL 3 with the GCC Runtime Library Exception 3.1)',[L+'/ucrt64-gcc/COPYING.RUNTIME',L+'/ucrt64-gcc/COPYING3']),
 (r'/sys-root/mingw/lib/(\.\./lib/)?(lib(mingw32|mingwex|msvcrt|moldname|user32|kernel32|gdi32|ws2_32|advapi32|shell32|ole32|dwmapi|shlwapi|dxguid|bcrypt|uuid|ucrt\w*)\.a|crt\w+\.o)$','mingw-w64 runtime and Windows import libraries '+version('ucrt64-crt'),[L+'/ucrt64-crt/COPYING',L+'/ucrt64-crt/DISCLAIMER',L+'/ucrt64-crt/DISCLAIMER.PD'])]
H=[('xorgproto 2026.1, headers',sorted(glob.glob(S+'/xorgproto-2026.1/COPYING-*'))),('xtrans 1.6.0, its code is compiled into the server',[S+'/xtrans-1.6.0/COPYING']),('libX11 1.8.14, headers only',[S+'/libX11-1.8.14/COPYING']),
 ('xkeyboard-config 2.48, the data behind the compiled keymaps',[S+'/xkeyboard-config-2.48/COPYING'])]
libs,objs=set(),set()
for l in open(M,errors='replace'):
    m=re.match(r'\s*\.(?:text|rdata|data|bss|idata|tls|ctors|CRT)\S*\s+0x[0-9a-f]+\s+0x([0-9a-f]+)\s+(\S.*)$',l)
    if m and int(m[1],16):
        f=m[2].strip(); a=re.match(r'(.*\.a)\((.*)\)$',f); (libs if a or f.startswith('/') else objs).add(re.sub(r'/[^/]+/\.\./','/',a[1]) if a else f)
        if a and 'libXfont2' in a[1]: objs.add('XFONT/'+a[2])
bad=[]; parts={}
for f in sorted(libs):
    for rx,n,t in P:
        if re.search(rx,f): parts.setdefault(n,t); break
    else: bad.append('no licence known for '+f)
src={}
for c in json.load(open(CC)): src[c['output']]=os.path.normpath(os.path.join(c['directory'],c['file']))
def header(p): # every comment with a copyright in it
    s=open(p,errors='replace').read(); return [c for c in re.findall(r'/\*.*?\*/',s,re.S) if re.search(r'copyright|permission is hereby|public domain',c,re.I) and len(c)>60]
clean=lambda c:'\n'.join(re.sub(r'^\s*(/\*+|\*+/|\*)?\s?|\s*\*+/\s*$','',x).rstrip() for x in c.split('\n')).strip()
heads={}; none=[]; nsrc=0
for o in sorted(objs):
    if o.startswith('XFONT/'):
        g=glob.glob(S+'/libXfont2-2.0.10/src/**/'+o[6:-2]+'.c',recursive=True)
    else: g=[src[o]] if o in src else []
    if not g: bad.append('no source file for '+o); continue
    nsrc+=1; h=[x for p in g for x in header(p)]
    if not h: none.append(os.path.relpath(g[0],S))
    for x in h: heads.setdefault(re.sub(r'\W+',' ',clean(x)).lower(),[clean(x),[]])[1].append(os.path.relpath(g[0],S))
for k,(x,w) in heads.items():
    if re.search(r'advertising materials',k): bad.append('advertising clause in '+', '.join(w))
    if re.search(r'gnu (lesser |library )?general public',k) and 'bison' not in k and 'special exception' not in k: bad.append('GNU licence in '+', '.join(w))
def text(t):
    if t=='zlib.h':
        s=open(glob.glob('/usr/x86_64-w64-mingw32ucrt/sys-root/mingw/include/zlib.h')[0]).read(); return clean(re.search(r'/\* zlib\.h.*?\*/',s,re.S)[0])
    s=open(t,errors='replace').read().strip(); assert len(s)>50,t; return s
with open(OUT,'w') as o:
    o.write('myxterm-xserver: the parts of this program, taken from the linker\'s map file\n\nX.Org X server 26.1.0 (hw/xwin), changed; the changes are published beside its build script.\n'+''.join(f'{n}\n' for n in sorted(parts))+''.join(f'{n}\n' for n,_ in H)+'\nBuilt with these packages of Fedora:\n'+tools)
    for n,ts in [('X.Org X server 26.1.0',[S+'/xorg-server-26.1.0/COPYING'])]+sorted(parts.items())+H:
        o.write('\n'+'='*100+f'\n{n}\n'+'='*100+'\n')
        for t in ts: o.write('\n'+text(t)+'\n')
    o.write('\n'+'='*100+'\nNotices in the source files that were compiled in (X.Org X server and libXfont2), each once\n'+'='*100+'\n')
    for x,w in heads.values(): o.write('\n'+x+'\n'+'-'*40+'\n')
print(f'{len(parts)} libraries and runtimes, {nsrc} source files of the server and libXfont2, {len(heads)} different notices in them, {len(none)} files without any: {" ".join(none[:12])}')
for b in bad: print('FAIL',b)
print('PASS every linked part has its text' if not bad else f'{len(bad)} faults'); sys.exit(bool(bad))
