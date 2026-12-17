from pathlib import Path
import bpy as b
from math import sin, cos, pi
from mathutils import Vector
root=Path(__file__).resolve().parent
s=b.context.scene
deck=b.data.objects['Rounded deck']
for v in deck.data.vertices:
    if v.co.z<-.1: v.co.z=-1.72
deck.data.update()
b.data.objects['Lower shell'].location.z-=.5
mat=deck.data.materials[0]
t=mat.node_tree
p=t.nodes.get('Principled BSDF').inputs
noise=next(n for n in t.nodes if n.type=='TEX_NOISE')
noise.inputs['Scale'].default_value=39
bump=next(n for n in t.nodes if n.type=='BUMP')
bump.inputs['Distance'].default_value=.014
bump.inputs['Strength'].default_value=.5
ramp=t.nodes.new('ShaderNodeValToRGB')
ramp.color_ramp.elements[0].position=.28
ramp.color_ramp.elements[0].color=(.56,.009,.026,1)
ramp.color_ramp.elements[1].position=.72
ramp.color_ramp.elements[1].color=(.94,.043,.068,1)
t.links.new(noise.outputs['Fac'],ramp.inputs[0])
t.links.new(ramp.outputs[0],p['Base Color'])

def pigment(name,c,rough):
    m=b.data.materials.new(name)
    m.use_nodes=True
    bs=next(n for n in m.node_tree.nodes if n.type=='BSDF_PRINCIPLED').inputs
    bs['Base Color'].default_value=(*c,1)
    bs['Roughness'].default_value=rough
    return m
wine=pigment('Burgundy recess',(.111,.004,.009),.76)
mesh=pigment('Woven crimson',(.37,.012,.023),.65)
black=pigment('Acoustic backing',(.014,.002,.004),.95)
# Rounded rectangles in the local wall plane, extruded along the wall normal.
def panel(name,loc,w,h,r,d,m,side=False):
    ring=[]
    for k,(a,c) in enumerate(((1,1),(-1,1),(-1,-1),(1,-1))):
        for j in range(13):
            q=(k+j/12)*pi/2
            ring.append((a*(w/2-r)+r*cos(q),c*(h/2-r)+r*sin(q)))
    n=len(ring)
    verts=[(x,y,z) for y in (0,-d) for x,z in ring]
    faces=[tuple(reversed(range(n))),tuple(range(n,2*n))]+[(i,(i+1)%n,(i+1)%n+n,i+n) for i in range(n)]
    data=b.data.meshes.new(name);data.from_pydata(verts,[],faces);data.update()
    o=b.data.objects.new(name,data);s.collection.objects.link(o);o.location=loc
    if side:o.rotation_euler.z=pi/2
    data.materials.append(m)
    be=o.modifiers.new('Rolled edges','BEVEL');be.width=min(d*.35,.014);be.segments=4
    o.modifiers.new('Normals','WEIGHTED_NORMAL')
    return o
panel('Speaker gasket',(0,-1.879,-.89),2.55,1.005,.31,.033,wine)
panel('Speaker face',(0,-1.903,-.89),2.47,.924,.27,.019,mesh)
# Recessed honeycomb cells with a lit inner bevel and dark fabric behind.
verts=[];faces=[];ids=[]
for row in range(-5,6):
    for col in range(-15,16):
        x=(col+.5*(row%2))*.077;z=row*.067
        if max(0,abs(x)-.965)**2+max(0,abs(z)-.192)**2>.201**2:continue
        start=len(verts)
        for radius,y in ((.028,-1.929),(.021,-1.923)):
            for j in range(12):
                a=j*pi/6;verts.append((x+radius*cos(a),y,z-.89+radius*sin(a)))
        for j in range(12):
            k=(j+1)%12;faces.append((start+j,start+k,start+12+k,start+12+j));ids.append(0)
        faces.append(tuple(range(start+12,start+24)));ids.append(1)
data=b.data.meshes.new('Grille');data.from_pydata(verts,[],faces);data.materials.append(mesh);data.materials.append(black)
for f,i in zip(data.polygons,ids):f.material_index=i
s.collection.objects.link(b.data.objects.new('Speaker perforations',data))
for i in range(9):
    y=(i-4)*.205
    cutter=panel('Vent cutter',(1.89,y,-.89),.103,.86,.051,.2,wine,True)
    mod=deck.modifiers.new('Air slot','BOOLEAN');mod.operation='DIFFERENCE';mod.object=cutter
    cutter.hide_render=True;cutter.display_type='WIRE'
    panel('Vent lining',(1.892,y,-.89),.097,.848,.048,.015,wine,True)
be=deck.modifiers.new('Slot highlights','BEVEL');be.width=.009;be.segments=3
cam=s.camera
cam.rotation_euler=(Vector((-.065,-.18,-.55))-cam.location).to_track_quat('-Z','Y').to_euler()
s.render.resolution_x=s.render.resolution_y=1440
s.cycles.samples=32
s.render.filepath='//cabinet.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'cabinet.blend'))
b.ops.render.render(write_still=True)
import numpy as np
im=b.data.images.load(str(root/'cabinet.png'))
a=np.empty(1440*1440*4,dtype=np.float32);im.pixels.foreach_get(a);a=a.reshape(1440,1440,4);yy,xx=np.where(a[:,:,3]>.1);print('Bounds',xx.min(),xx.max(),yy.min(),yy.max());assert min(xx.min(),yy.min())>0 and max(xx.max(),yy.max())<1439
im.scale(540,540);im.filepath_raw=str(root/'cabinet-preview.png');im.save()
