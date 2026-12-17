from pathlib import Path
import bpy as b

root = Path(__file__).resolve().parent
s = b.context.scene
deck = b.data.objects['Rounded deck']
foot = b.data.objects['Lower shell']
print('Initial deck:', tuple(deck.dimensions))
# Leave the turntable plane at zero and move only the bottom surface.
deck.scale.z = 1
for v in deck.data.vertices:
    if v.co.z < -.1:
        v.co.z = -1.22
deck.data.update()
deck.modifiers[0].width = .164
foot.location.z = -.726
foot.scale.xy = (.95, .95)
mat = deck.data.materials[0].copy()
mat.name = 'Poppy | fine powder coat'
deck.data.materials[0] = mat
tree = mat.node_tree
p = tree.nodes.get('Principled BSDF').inputs
p['Coat Weight'].default_value = 0
p['Specular IOR Level'].default_value = .24
p['Roughness'].default_value = .74
p['Base Color'].default_value = (.77,.022,.048,1)
for node in tree.nodes:
    if node.type == 'TEX_NOISE':
        node.inputs['Scale'].default_value = 75
        node.inputs['Detail'].default_value = 2.5
    if node.type == 'BUMP':
        node.inputs['Strength'].default_value = .32
        node.inputs['Distance'].default_value = .008
for light in s.objects:
    if light.type == 'LIGHT' and light.location.y < -3:
        light.data.energy = 105
        light.data.size = 4.5
b.context.view_layer.update()
print('Final deck:', tuple(deck.dimensions))
s.render.filepath = '//matte.png'
b.ops.wm.save_as_mainfile(filepath=str(root/'matte.blend'))
b.ops.render.render(write_still=True)
