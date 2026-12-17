import bpy as b
from pathlib import Path
from math import hypot
root=Path(b.data.filepath).parent
s=b.context.scene
objs=b.data.objects
rim=objs['Turned rim']
x,y=rim.location.xy
parts=[o for o in s.objects if o.type=='MESH' and hypot(o.location.x-x,o.location.y-y)<.001]
print('Assembly',len(parts),x,y)
assert len(parts)>50 and objs['Record'] in parts
for o in parts:
    o.location.x=-.145
    o.location.y=-.025
    o.scale.x*=.935
    o.scale.y*=.935
b.context.view_layer.update()
def dist(name):
    return (objs[name].location.xy-rim.location.xy).length
r=rim.dimensions.x/2
print('Left clearance',2+rim.location.x-r,'bearing clearance',dist('Bearing seat')-r-.34,'needle radius',dist('Stylus'))
assert 2+rim.location.x-r>.32 and dist('Bearing seat')>r+.34 and .5<dist('Stylus')<objs['Record'].dimensions.x/2
s.render.filepath='//inset.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'inset.blend'))
b.ops.render.render(write_still=True)
im=b.data.images.load(str(root/'inset.png'))
im.scale(560,560)
im.filepath_raw=str(root/'inset-preview.png')
im.save()
