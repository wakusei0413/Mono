from pathlib import Path
from io import BytesIO
from subprocess import check_output
import resvg_py
from PIL import Image, ImageDraw

root = Path(__file__).parent
base = '''<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 256 256">
<defs>
  <linearGradient id="red" x2=".18" y2="1">
    <stop stop-color="#ff665e"/><stop offset=".53" stop-color="#fb2d49"/><stop offset="1" stop-color="#d61040"/>
  </linearGradient>
  <linearGradient id="light" x2="1" y2="1">
    <stop stop-color="#fff" stop-opacity="0"/><stop offset=".32" stop-color="#fff" stop-opacity="0"/>
    <stop offset=".49" stop-color="#fff8ed" stop-opacity=".34"/><stop offset=".67" stop-color="#fff" stop-opacity="0"/>
  </linearGradient>
  <linearGradient id="black" x2=".9" y2=".6">
    <stop stop-color="#161626"/><stop offset=".46" stop-color="#343045"/><stop offset="1" stop-color="#14121f"/>
  </linearGradient>
  <linearGradient id="silver" x2=".84" y2=".56">
    <stop stop-color="#fdf9ff"/><stop offset=".27" stop-color="#d1d5e8"/><stop offset=".41" stop-color="#d4f3ff"/>
    <stop offset=".5" stop-color="#fffdf5"/><stop offset=".57" stop-color="#ffe0dc"/><stop offset=".76" stop-color="#cacde1"/><stop offset="1" stop-color="#fff"/>
  </linearGradient>
  <filter id="depth" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="4"/></filter>
</defs>
<path fill="url(#red)" d="M128 22H92Q53 22 38 38T22 92V164Q22 203 38 218T92 234H164Q203 234 218 218T234 164V92Q234 53 218 38T164 22Z"/>
'''

def study(name, position, face, rim, label, index):
    svg = base + f'<g transform="{position}">\n'
    svg += '<circle cy="5" r="74" fill="#720023" opacity=".35" filter="url(#depth)"/>\n'
    svg += f'<circle r="76" fill="{rim}"/><circle r="{76-rim_width}" fill="{face}"/>\n'
    for r in (40,46,52,58,62):
        svg += f'<circle r="{r}" stroke="#fff" stroke-opacity=".17" stroke-width=".8" fill="none"/>\n'
    svg += '<circle r="64" fill="url(#light)"/>\n'
    svg += f'<circle r="22" fill="{label}"/><circle r="5" fill="{face}"/>\n'
    svg += index + '</g></svg>\n'
    (root/(name+'.svg')).write_text(svg,encoding='utf8')
    return Image.open(BytesIO(resvg_py.svg_to_bytes(svg_string=svg))).convert('RGBA')

original = Image.open(BytesIO(check_output(['git','show','HEAD:apps/mono-desktop/assets/mono.png']))).convert('RGBA')
rim_width = 14
a = study('A','translate(128 128)','#d80e39','white','white','<path d="M0 -69V-39" stroke="white" stroke-width="14" stroke-linecap="round"/>')
rim_width = 8
b = study('B','translate(128 128)','url(#black)','white','white','''<path d="M0 -108V-61L-10 -43" stroke="#10091f" opacity=".46" stroke-width="17" stroke-linecap="round" fill="none" filter="url(#depth)"/>
<path d="M0 -107V-67Q0 -62 -3 -57L-11 -44" stroke="white" stroke-width="13" stroke-linecap="round" fill="none"/>
<circle cy="-107" r="10" fill="white"/>''')
rim_width = 6
c = study('C','translate(153 103) scale(1.16)','url(#silver)','white','#f52949','''<path d="M0 -72V-41" stroke="#f52949" stroke-width="12" stroke-linecap="round"/>''')
sheet = Image.new('RGB',(1440,550),'#f4f5f8')
draw = ImageDraw.Draw(sheet)
draw.rectangle((0,390,1440,550),fill='#24242a')
for n,img in enumerate((original,a,b,c)):
    for size,y in ((248 if not n else 300,190),(64,470)):
        thumb = img.resize((size,size),Image.Resampling.LANCZOS)
        if n and size==64:
            thumb = img.resize((76,76),Image.Resampling.LANCZOS)
        sheet.paste(thumb,(180+360*n-thumb.width//2,y-thumb.height//2),thumb)
    print(n,img.getbbox())
sheet.save(root/'comparison.png')
