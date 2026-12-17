from pathlib import Path
import bpy as b
from mathutils import Vector
from math import radians, sin, cos

root=Path(__file__).resolve().parent
s=b.context.scene
s.render.filepath='//balanced.png'
s.cycles.samples=32
s.world.color=(.19,.20,.24)
for o in list(s.objects):
    if o.type=='LIGHT':
        b.data.objects.remove(o,do_unlink=True)
        continue
    if o.type=='CAMERA': continue
    if o.name in ('Rounded deck','Lower shell'):
        o.scale.z=1.36
    elif o.location.x < -.4:
        o.location.x+=.14
        o.location.y-=.21
        o.scale.x=o.scale.y=1.035
    elif o.name in ('Speed dial foot','Speed dial','Speed dial face','Index'):
        o.location.y+=.07
    else:
        o.location.x+=.055
        o.location.z+=.085
        if o.name=='Bearing':
            o.scale.z=1.65
            o.location.z-=.046
        if o.name=='Stylus':
            o.scale.z=2.1
            o.location.z-=.046

for pos,w,h,energy,col in [((-4,-2,5),3.6,4,490,(1,.93,.85)),((1,4,3),4,.8,460,(1,.92,.86)),((4,-1,4),1.3,4,130,(.76,.86,1)),((0,-5,.5),4,2,46,(1,.72,.68))]:
    b.ops.object.light_add(type='AREA',location=pos)
    l=b.context.object
    l.rotation_euler=(-Vector(pos)).to_track_quat('-Z','Y').to_euler()
    l.data.shape='RECTANGLE'
    l.data.size=w
    l.data.size_y=h
    l.data.color=col
    l.data.energy=energy

cam=s.camera
yaw=radians(8)
pitch=radians(39)
ray=Vector((sin(yaw)*sin(pitch),-cos(yaw)*sin(pitch),cos(pitch)))
cam.location=Vector((-.07,0,-.135))+ray*12
cam.rotation_euler=(-ray).to_track_quat('-Z','Y').to_euler()
cam.data.ortho_scale=5.08
b.ops.wm.save_as_mainfile(filepath=str(root/'balanced.blend'))
b.ops.render.render(write_still=True)
