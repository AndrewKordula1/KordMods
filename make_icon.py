from PIL import Image, ImageDraw
import os
def render(size):
    S=1024; im=Image.new('RGBA',(S,S),(0,0,0,0)); d=ImageDraw.Draw(im)
    # green cover + white sheet, family with KordTab/Task Manager
    d.rounded_rectangle([250,90,830,950],55,fill=(6,162,132,255))
    d.rounded_rectangle([190,60,770,920],55,fill=(255,255,255,255),outline=(210,215,212,255),width=6)
    # isometric block
    cx,cy,r=480,430,220
    top=[(cx,cy-r),(cx+r,cy-r//2),(cx,cy),(cx-r,cy-r//2)]
    left=[(cx-r,cy-r//2),(cx,cy),(cx,cy+r),(cx-r,cy+r//2)]
    right=[(cx,cy),(cx+r,cy-r//2),(cx+r,cy+r//2),(cx,cy+r)]
    d.polygon(top,fill=(7,197,160,255)); d.polygon(left,fill=(90,70,55,255)); d.polygon(right,fill=(65,50,40,255))
    # download/update arrow green
    if size>=32:
        d.rounded_rectangle([330,770,630,810],20,fill=(190,200,196,255))
        d.polygon([(480,760),(410,690),(455,690),(455,640),(505,640),(505,690),(550,690)],fill=(6,162,132,255))
    im=im.resize((size,size),Image.LANCZOS); return im
for s in [16,24,32,48,64,128,256,512]:
    p=f'icons/hicolor/{s}x{s}/apps'; os.makedirs(p,exist_ok=True); render(s).save(f'{p}/kordmods.png')
render(512).save('icon-preview.png')
