import bpy as b
from math import sin, cos, pi, copysign
from pathlib import Path
from mathutils import Vector

folder = Path(__file__).parent
b.ops.wm.read_factory_settings(use_empty=True)
s = b.context.scene
s.render.engine = 'CYCLES'
s.cycles.samples = 16
s.cycles.max_bounces = 3
s.cycles.use_denoising = True
s.render.resolution_x = s.render.resolution_y = 1024
s.render.resolution_percentage = 100
s.render.film_transparent = True
s.view_settings.view_transform = 'Standard'
s.world = b.data.worlds.new('Studio')
s.world.color = (.32,.32,.37)

def material(name, rgb, rough, metal=0):
    m = b.data.materials.new(name)
    m.use_nodes = True
    bs = m.node_tree.nodes.get('Principled BSDF')
    bs.inputs['Base Color'].default_value = (*rgb,1)
    bs.inputs['Roughness'].default_value = rough
    bs.inputs['Metallic'].default_value = metal
    return m

red = material('Poppy satin',(.86,.013,.048),.37)
white = material('Porcelain',(.95,.96,1),.26,.12)
disc = material('Graphite',(.013,.016,.03),.29,.55)
groove = material('Cut grooves',(.059,.068,.098),.36,.48)

def finish(o, name, mat, width):
    o.name = name
    o.data.materials.append(mat)
    if width:
        mod = o.modifiers.new('Soft edge','BEVEL')
        mod.width = width
        mod.segments = 8
        o.modifiers.new('Normals','WEIGHTED_NORMAL')
    return o

def slab(name, xy, z, depth, mat, bevel):
    n = len(xy)
    vertices = [(x,y,h) for h in (z-depth,z) for x,y in xy]
    faces = [tuple(reversed(range(n))),tuple(range(n,2*n))]
    faces += [(i,(i+1)%n,(i+1)%n+n,i+n) for i in range(n)]
    mesh = b.data.meshes.new(name)
    mesh.from_pydata(vertices,[],faces)
    mesh.update()
    o = b.data.objects.new(name,mesh)
    s.collection.objects.link(o)
    return finish(o,name,mat,bevel)

angles = [2*pi*i/384 for i in range(384)]
def curve(x):
    return copysign(abs(x)**.44,x)

slab('Sleeve',[(1.88*curve(cos(a))-.16,1.88*curve(sin(a))-.16) for a in angles],0,.23,red,.099)
slab('LP',[(1.81*cos(a)+.27,1.81*sin(a)+.27) for a in angles],-.25,.065,disc,.024)
for i in range(14):
    b.ops.mesh.primitive_torus_add(major_radius=1.766-i*.028,minor_radius=.0045,major_segments=320,minor_segments=8,location=(.27,.27,-.249))
    finish(b.context.object,'Track',groove,0)

# Original 32-unit symbol, with the outer stroke and index joined as one mesh.
def cylinder(r,z,d):
    b.ops.mesh.primitive_cylinder_add(vertices=256,radius=r,depth=d,location=(-.16,-.16,z))
    return b.context.object

def combine(target,tool,operation):
    b.context.view_layer.objects.active = target
    mod = target.modifiers.new('Profile','BOOLEAN')
    mod.object = tool
    mod.operation = operation
    b.ops.object.modifier_apply(modifier=mod.name)
    b.data.objects.remove(tool,do_unlink=True)

u = .074
ring = cylinder(15.5*u,.036,.08)
combine(ring,cylinder(12.5*u,.036,.22),'DIFFERENCE')
tab = [(-.16+1.5*u*cos(a),-.16+8*u+1.5*u*sin(a)) for a in angles[192:]]
tab += [(-.16+1.5*u,-.16+14*u),(-.16-1.5*u,-.16+14*u)]
combine(ring,slab('Index',tab,.076,.08,white,0),'UNION')
finish(ring,'Mono rim',white,.023)
finish(cylinder(4.5*u,.04,.09),'Mono center',white,.031)

for xyz,power,size,tint in [((-3,4,5),620,4.5,(1,.97,.93)),((4,-2,4),155,4,(.8,.86,1)),((3,4,1),200,2,(.77,.85,1))]:
    b.ops.object.light_add(type='AREA',location=xyz)
    light = b.context.object
    light.rotation_euler = (-Vector(xyz)).to_track_quat('-Z','Y').to_euler()
    light.data.energy = power
    light.data.size = size
    light.data.color = tint
b.ops.object.camera_add(location=(0,0,9))
s.camera = b.context.object
s.camera.data.type = 'ORTHO'
s.camera.data.ortho_scale = 4.7
s.render.filepath = '//mono.png'
b.ops.wm.save_as_mainfile(filepath=str(folder/'mono.blend'))
b.ops.render.render(write_still=True)
