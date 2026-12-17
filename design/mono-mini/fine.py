import bpy as b
from pathlib import Path
from mathutils import Vector
from math import pi
root=Path(b.data.filepath).parent
s=b.context.scene
O=b.data.objects
for name in ('Stylus','Index','Headshell','Tip'):
    b.data.objects.remove(O[name],do_unlink=True)
for o in list(s.objects):
    if o.name.startswith('Microgroove'): b.data.objects.remove(o,do_unlink=True)

def part(o,name,mat,r):
    o.name=name
    o.data.materials.append(b.data.materials[mat])
    for f in o.data.polygons:f.use_smooth=True
    m=o.modifiers.new('Rolled','BEVEL');m.width=r;m.segments=6;m.harden_normals=True
    o.modifiers.new('Normals','WEIGHTED_NORMAL')

def shaft(name,a,z,r1,r2,mat):
    a,z=Vector(a),Vector(z)
    b.ops.mesh.primitive_cone_add(vertices=64,radius1=r1,radius2=r2,depth=(z-a).length,location=(a+z)/2)
    o=b.context.object;o.rotation_euler=(z-a).to_track_quat('Z','Y').to_euler();part(o,name,mat,min(.01,r1*.32))
shaft('Dial dot',(1.50,-1.25,.252),(1.50,-1.25,.265),.024,.022,'Poppy enamel')
arm=O['Bent tonearm'].data
arm.bevel_depth=.079
arm.materials[0]=b.data.materials['Frosted aluminium']
shaft('Ferrule',(.978,-.764,.819),(.89,-.852,.819),.101,.1,'Champagne spindle')
for name,x,y,z,w,l,h,r,mat in [('Cartridge',.773,-.969,.822,.297,.48,.193,.077,'Porcelain'),('Inlay',.692,-1.05,.916,.157,.041,.016,.007,'Poppy enamel'),('Shoe',.768,-.974,.701,.18,.23,.066,.031,'Frosted aluminium')]:
    b.ops.mesh.primitive_cube_add(size=1,location=(x,y,z));o=b.context.object;o.dimensions=(w,l,h);b.ops.object.transform_apply(location=False,rotation=False,scale=True);o.rotation_euler.z=-pi/4;part(o,name,mat,r)
shaft('Cantilever',(.79,-.95,.681),(.666,-1.059,.59),.032,.017,'Champagne spindle')
shaft('Diamond',(.666,-1.059,.591),(.666,-1.059,.554),.016,.002,'Bright aluminium')
face=O['Playing surface'];tree=face.data.materials[0].node_tree
p=next(n for n in tree.nodes if n.type=='BSDF_PRINCIPLED').inputs
p['Anisotropic'].default_value=.83
p['Base Color'].default_value=(.009,.011,.018,1)
node=tree.nodes.new;link=tree.links.new
uv=node('ShaderNodeTexCoord');v=node('ShaderNodeVectorMath');v.operation='LENGTH';link(uv.outputs['Object'],v.inputs[0]);waves=[]
for freq in (474,41):
    mult=node('ShaderNodeMath');mult.operation='MULTIPLY';mult.inputs[1].default_value=freq;link(v.outputs['Value'],mult.inputs[0]);wave=node('ShaderNodeMath');wave.operation='SINE';link(mult.outputs[0],wave.inputs[0]);waves.append(wave.outputs[0])
bump=node('ShaderNodeBump');bump.inputs['Strength'].default_value=.18;bump.inputs['Distance'].default_value=.00075;link(waves[0],bump.inputs['Height']);link(bump.outputs[0],p['Normal'])
rough=node('ShaderNodeMath');rough.operation='MULTIPLY_ADD';rough.inputs[1].default_value=.036;rough.inputs[2].default_value=.254;link(waves[1],rough.inputs[0]);link(rough.outputs[0],p['Roughness'])
for r in (.494,.524,.717,.931,1.14,1.303,1.321):
    b.ops.mesh.primitive_torus_add(major_radius=r,minor_radius=.0038,major_segments=384,minor_segments=8,location=(-.145,-.025,.554));o=b.context.object;o.data.materials.append(b.data.materials['Lead out'])
assert 1.26< (O['Diamond'].location.xy-face.location.xy).length <face.dimensions.x/2
s.cycles.samples=40;s.render.filepath='//fine.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'fine.blend'))
b.ops.render.render(write_still=True)
im=b.data.images.load(str(root/'fine.png'));im.scale(640,640);im.filepath_raw=str(root/'fine-preview.png');im.save()
