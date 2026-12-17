import bpy as b
from mathutils import Vector
from pathlib import Path
from math import pi, cos, sin

root = Path(__file__).resolve().parent
s = b.context.scene
objects = b.data.objects
def finish(name, color, gloss, metal, scale, strength):
    material = b.data.materials[name]
    tree = material.node_tree
    p = tree.nodes.get('Principled BSDF').inputs
    p['Base Color'].default_value = (*color,1)
    p['Roughness'].default_value = gloss
    p['Metallic'].default_value = metal
    if scale:
        tex = tree.nodes.new('ShaderNodeTexNoise')
        coords = tree.nodes.new('ShaderNodeTexCoord')
        tree.links.new(coords.outputs['Object'],tex.inputs['Vector'])
        tex.inputs['Scale'].default_value = scale
        tex.inputs['Detail'].default_value = 2
        bump = tree.nodes.new('ShaderNodeBump')
        bump.inputs['Strength'].default_value = strength
        bump.inputs['Distance'].default_value = .004
        tree.links.new(tex.outputs['Fac'],bump.inputs['Height'])
        tree.links.new(bump.outputs[0],p['Normal'])
    if metal > .6:
        t = tree.nodes.new('ShaderNodeTangent')
        t.direction_type = 'RADIAL'
        t.axis = 'Z'
        tree.links.new(t.outputs[0],p['Tangent'])
        p['Anisotropic'].default_value = .63
    return p

paint=finish('Poppy enamel',(.82,.016,.038),.32,0,109,.16)
paint['Coat Weight'].default_value=.38
paint['Coat Roughness'].default_value=.22
finish('Frosted aluminium',(.64,.69,.78),.31,.86,155,.12)
finish('Porcelain',(.96,.89,.78),.23,.06,74,.045)
finish('Pressed vinyl',(.006,.007,.012),.235,.27,0,0)['Anisotropic'].default_value=.91
finish('Lead out',(.009,.01,.018),.33,.16,0,0)

def drum(name,x,y,r,lo,hi,mat,w):
    b.ops.mesh.primitive_cylinder_add(vertices=192,radius=r,depth=hi-lo,location=(x,y,(lo+hi)/2))
    o=b.context.object
    o.name=name
    o.data.materials.append(b.data.materials[mat])
    for f in o.data.polygons: f.use_smooth=True
    bevel=o.modifiers.new('Rolled edge','BEVEL')
    bevel.width=w
    bevel.segments=6
    bevel.harden_normals=True
    o.modifiers.new('Normals','WEIGHTED_NORMAL')

# Maintain the bearing and stylus contacts while raising the platter.
for o in list(s.objects):
    if o.type=='LIGHT':
        b.data.objects.remove(o,do_unlink=True)
    elif o.type=='CAMERA': continue
    elif o.name=='Rounded deck':
        o.scale.z=1.46
        o.modifiers[0].width=.215
    elif o.name=='Lower shell':
        o.location.z=-.236
        o.scale.xy=(.98,.98)
    elif o.location.x<-.4:
        o.location.x+=.072
        o.location.y-=.18
        o.location.z+=.209
    elif o.name in ('Speed dial','Speed dial face','Index'):
        o.location.z+=.06
    elif o.name!='Speed dial foot':
        o.location.z+=.361
        if o.name=='Stylus':
            o.scale.z=2.85
            o.location.z-=.077
        elif o.name=='Bent tonearm': o.data.bevel_depth=.112

drum('Recessed drive',-.388,-.085,1.31,-.02,.22,'Lead out',.028)
drum('Spun skirt',-.388,-.085,1.52,.126,.31,'Frosted aluminium',.036)
drum('Polished lip',-.388,-.085,1.535,.16,.19,'Bright aluminium',.01)
drum('Pivot tower',1.43,1.16,.282,-.01,.39,'Frosted aluminium',.047)
drum('Bearing seat',1.43,1.16,.34,-.01,.102,'Oxblood rubber',.034)
drum('Dial collar',1.469,-1.327,.17,.03,.105,'Bright aluminium',.012)
for i in range(48):
    a=2*pi*i/48
    drum('Knurl',1.469+.19*cos(a),-1.327+.19*sin(a),.009,.13,.208,'Frosted aluminium',.004)

s.world.color=(.245,.255,.29)
for pos,w,h,energy,col in [((-4,1.4,5.8),3.6,3,620,(1,.91,.83)),((3.6,-2.4,4),1.25,4,193,(.8,.89,1)),((-.4,4.5,2.6),4,.7,390,(1,.95,.9)),((-1,-4,1.7),3,2,77,(1,.84,.78))]:
    b.ops.object.light_add(type='AREA',location=pos)
    light=b.context.object
    light.rotation_euler=(-Vector(pos)).to_track_quat('-Z','Y').to_euler()
    light.data.shape='RECTANGLE'
    light.data.size=w
    light.data.size_y=h
    light.data.energy=energy
    light.data.color=col

cam=s.camera
cam.data.type='PERSP'
cam.data.lens=63
cam.location=(2.92,-6.75,7.46)
cam.rotation_euler=(Vector((-.08,-.16,-.18))-cam.location).to_track_quat('-Z','Y').to_euler()
s.render.resolution_x=s.render.resolution_y=1280
s.cycles.samples=40
s.render.filepath='//depth.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'depth.blend'))
b.ops.render.render(write_still=True)
