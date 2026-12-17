import bpy as b
from math import pi, sin, cos, radians, atan2
from mathutils import Vector
from pathlib import Path

root = Path(__file__).resolve().parent
b.ops.wm.read_factory_settings(use_empty=True)
s=b.context.scene
s.render.engine='CYCLES'
s.cycles.samples=24
s.cycles.max_bounces=4
s.cycles.use_denoising=True
s.render.resolution_x=s.render.resolution_y=1024
s.render.resolution_percentage=100
s.render.film_transparent=True
s.view_settings.view_transform='AgX'
s.view_settings.look='AgX - Medium High Contrast'
s.world=b.data.worlds.new('Softbox')
s.world.color=(.42,.435,.49)

def mat(name,c,r,m=0,coat=0):
    a=b.data.materials.new(name)
    a.use_nodes=True
    p=a.node_tree.nodes.get('Principled BSDF').inputs
    p['Base Color'].default_value=(*c,1)
    p['Metallic'].default_value=m
    p['Roughness'].default_value=r
    p['Coat Weight'].default_value=coat
    return a

red=mat('Poppy enamel',(.87,.016,.049),.34,0,.24)
base=mat('Oxblood rubber',(.27,.005,.018),.46)
milk=mat('Porcelain',(.97,.91,.81),.24,.08,.24)
alu=mat('Frosted aluminium',(.75,.78,.86),.26,.8)
edge=mat('Bright aluminium',(.84,.86,.92),.17,.94)
lp=mat('Pressed vinyl',(.009,.011,.019),.29,.19)
ink=mat('Lead out',(.005,.006,.01),.19,.13)
brass=mat('Champagne spindle',(.91,.5,.17),.22,.78)

def finish(o,name,material,r):
    o.name=name
    o.data.materials.append(material)
    for f in o.data.polygons: f.use_smooth=True
    if r:
        mod=o.modifiers.new('Soft machined edge','BEVEL')
        mod.width=r
        mod.segments=8
        mod.harden_normals=True
        o.modifiers.new('Surface','WEIGHTED_NORMAL')
    return o

def body(name,w,h,corner,z,d,bevel,material):
    pts=[]
    for k,(x,y) in enumerate([(1,1),(-1,1),(-1,-1),(1,-1)]):
        for i in range(33):
            a=(k+i/32)*pi/2
            pts.append((x*(w/2-corner)+corner*cos(a),y*(h/2-corner)+corner*sin(a)))
    n=len(pts)
    mesh=b.data.meshes.new(name)
    mesh.from_pydata([(x,y,t) for t in (z-d,z) for x,y in pts],[],[tuple(reversed(range(n))),tuple(range(n,2*n))]+[(i,(i+1)%n,n+(i+1)%n,i+n) for i in range(n)])
    mesh.update()
    o=b.data.objects.new(name,mesh)
    s.collection.objects.link(o)
    return finish(o,name,material,bevel)

def disk(name,xy,r,z,h,material,bevel):
    b.ops.mesh.primitive_cylinder_add(vertices=256,radius=r,depth=h,location=(*xy,z-h/2))
    return finish(b.context.object,name,material,bevel)

body('Lower shell',3.92,3.69,.69,-.48,.145,.066,base)
body('Rounded deck',4,3.77,.73,0,.5,.183,red)
C=(-.46,.095)
disk('Floating bed',C,1.46,.103,.132,base,.043)
disk('Turned rim',C,1.605,.238,.166,alu,.052)
disk('White halo',C,1.59,.285,.092,milk,.042)
disk('Record',C,1.46,.342,.072,ink,.023)
disk('Playing surface',C,1.429,.345,.011,lp,.003)
# Radial shader tangent gives a pair of moving highlights along the grooves.
tree=lp.node_tree
bs=tree.nodes.get('Principled BSDF')
t=tree.nodes.new('ShaderNodeTangent')
t.direction_type='RADIAL'
t.axis='Z'
tree.links.new(t.outputs[0],bs.inputs['Tangent'])
bs.inputs['Anisotropic'].default_value=.88
for i,r in enumerate([.59,.61,.89,1.13,1.36,1.39]+[.64+i*.017 for i in range(42)]):
    b.ops.mesh.primitive_torus_add(major_segments=288,minor_segments=8,major_radius=r,minor_radius=.006 if i<6 else .0022,location=(*C,.345))
    finish(b.context.object,'Microgroove',ink,0)
disk('Paper label',C,.46,.359,.018,milk,.008)
disk('Red hub',C,.145,.379,.023,red,.011)
disk('Pin',C,.065,.447,.083,edge,.026)
P=(1.43,1.16)
disk('Bearing',P,.316,.148,.16,base,.045)
disk('Swivel',P,.29,.52,.398,alu,.051)
disk('Pivot cap',P,.248,.59,.094,milk,.042)
disk('Pivot inset',P,.103,.603,.018,brass,.008)
curve=b.data.curves.new('Bent tonearm','CURVE')
curve.dimensions='3D'
curve.bevel_depth=.098
curve.bevel_resolution=8
curve.use_fill_caps=True
sp=curve.splines.new('POLY')
path=[(1.43,1.16,.458),(1.43,-.15,.458)]
path += [(1.04+.39*cos(a),-.15-.39*sin(a),.458) for a in [i*pi/80 for i in range(1,21)]]
path += [(.836,-.906,.458)]
sp.points.add(len(path)-1)
for p,v in zip(sp.points,path):p.co=(*v,1)
arm=b.data.objects.new('Bent tonearm',curve)
s.collection.objects.link(arm)
curve.materials.append(milk)
for name,w,h,z,d,m in [('Stylus',.255,.365,.435,.084,ink),('Headshell',.335,.514,.597,.19,milk),('Tip',.19,.055,.603,.017,red)]:
    o=body(name,w,h,min(.091,h*.44),z,d,min(.058,d*.41),m)
    o.location.xy=(.775,-.967) if name=='Tip' else (.835,-.907)
    o.rotation_euler.z=-pi/4
disk('Speed dial foot',(1.469,-1.327),.221,.043,.06,base,.022)
disk('Speed dial',(1.469,-1.327),.191,.19,.16,alu,.032)
disk('Speed dial face',(1.469,-1.327),.158,.197,.012,milk,.005)
o=body('Index',.029,.105,.012,.201,.006,.002,base)
o.location.xy=(1.502,-1.248)
o.rotation_euler.z=-.4

for pos,power,w,h,col in [((-3,3,6),590,4,3,(1,.91,.83)),((4,1,4),330,1.1,4,(.8,.89,1)),((-1,-4,3),145,4,2,(1,.83,.8)),((-3,4,1),260,2,1,(1,.91,.89))]:
    b.ops.object.light_add(type='AREA',location=pos)
    l=b.context.object
    l.rotation_euler=(-Vector(pos)).to_track_quat('-Z','Y').to_euler()
    l.data.shape='RECTANGLE'
    l.data.size=w
    l.data.size_y=h
    l.data.energy=power
    l.data.color=col
b.ops.object.camera_add(location=(1.62,-4.85,10.3))
cam=s.camera=b.context.object
cam.rotation_euler=(Vector((-.04,0,-.09))-cam.location).to_track_quat('-Z','Y').to_euler()
cam.data.type='ORTHO'
cam.data.ortho_scale=5.48
s.render.filepath='//mono.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'mono.blend'))
b.ops.render.render(write_still=True)
