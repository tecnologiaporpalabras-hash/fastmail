"""Genera los fondos que trae la app (assets/backgrounds) y el logo de la barra de titulo.

Uso (necesita Pillow):

    python tools/make_backgrounds.py

Son degradados y ondas propios, hechos con esta receta: no hay fotos ni dibujos de terceros.
"""

import math
import pathlib
import random

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'assets' / 'backgrounds'
SIZE = (1920, 1200)


def rgb(code):
    return tuple(int(code[i:i + 2], 16) for i in (0, 2, 4))


def mesh(colors, columns, seed):
    """Degradado suave a partir de una rejilla de colores."""
    rng = random.Random(seed)
    rows = len(colors) // columns
    small = Image.new('RGB', (columns, rows))
    small.putdata([rgb(color) for color in colors])
    # Se amplia en dos pasos para que el cambio de color no siga la rejilla.
    middle = small.resize((96, 60), Image.BICUBIC).filter(ImageFilter.GaussianBlur(6))
    image = middle.resize(SIZE, Image.BICUBIC)
    # Grano casi invisible: sin el, los degradados largos hacen bandas.
    noise = Image.effect_noise((SIZE[0] // 2, SIZE[1] // 2), 10 + rng.random()).resize(SIZE)
    return Image.blend(image, Image.merge('RGB', (noise,) * 3), 0.018)


def wave(image, base, height, length, phase, color, alpha, blur=2):
    width, total = SIZE
    layer = Image.new('L', SIZE, 0)
    points = [(0, total)]
    for x in range(0, width + 12, 12):
        angle = x / length * math.tau + phase
        points.append((x, base * total + height * (math.sin(angle) + 0.45 * math.sin(angle * 1.9 + 1.3))))
    points.append((width, total))
    ImageDraw.Draw(layer).polygon(points, fill=int(alpha * 255))
    image.paste(Image.new('RGB', SIZE, rgb(color)), mask=layer.filter(ImageFilter.GaussianBlur(blur)))


def pulse():
    image = mesh(['5EF0E0', '35C3FF', '2F7BFF', '8FE9FF', '3A9BFF', '4B4DF0', 'B8F5EE', '6FB4FF', '7A4BE8'], 3, 1)
    for index in range(4):
        wave(image, 0.48 + index * 0.13, 70, 1700 - index * 170, index * 1.1, ['CFF8FF', '5AB8FF', '3F66F2', '5A36D6'][index], 0.35)
    return image


def aurora():
    image = mesh(['7FB4D6', '86CFD3', '8FA9E0', '62C4B4', '5FE0B4', '6FA2E0', '5E86CC', '7AD6CC', '9A80DC'], 3, 2)
    for index in range(3):
        wave(image, 0.35 + index * 0.16, 110, 2100 - index * 300, 2 + index * 0.9, ['7CF2C8', '58B8E8', '8A6BE0'][index], 0.22, 38)
    return image


def dawn():
    image = mesh(['FFE3C2', 'FFC7A8', 'F7A6B4', 'FFD0A6', 'FF9E8A', 'D98BC4', 'F28E7C', 'C46C9E', '7C5AA8'], 3, 3)
    for index in range(4):
        wave(image, 0.58 + index * 0.1, 46, 1300 + index * 160, index * 1.7, ['E98A8A', 'C06A96', '8A5598', '54407E'][index], 0.6)
    return image


def forest():
    image = mesh(['EAF4E2', 'CFE8D2', 'B8DDD0', 'C6E3C0', '9BCBAA', '86BDB0', '7FB08C', '5A9478', '3F7A70'], 3, 4)
    for index in range(5):
        wave(image, 0.46 + index * 0.11, 58, 1100 + index * 190, index * 2.1, ['A5CFAE', '7FB594', '5C9A7E', '3E7D69', '2A6156'][index], 0.62)
    return image


def lavender():
    return mesh(['F3E9FF', 'D9D2FF', 'C5DBFF', 'F6D6F2', 'CDB8F5', 'A9BDF7', 'F0BFE0', 'B79AE6', '8C9BE8'], 3, 5)


def sand():
    image = mesh(['F7F1E6', 'EFE3D0', 'E8DCCB', 'F2E6D3', 'E3D0B6', 'D8C4AC', 'E9D6BC', 'CDB394', 'B99C80'], 3, 6)
    for index in range(4):
        wave(image, 0.5 + index * 0.13, 64, 1900 - index * 140, 0.7 + index * 1.3, ['E6D2B4', 'D6BC99', 'C2A27E', 'A88767'][index], 0.5)
    return image


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for name, make in [('pulse', pulse), ('aurora', aurora), ('amanecer', dawn), ('bosque', forest), ('lavanda', lavender), ('arena', sand)]:
        image = make()
        image.save(OUT / f'{name}.jpg', quality=82, optimize=True, progressive=True)
        image.resize((240, 150), Image.LANCZOS).save(OUT / f'{name}-mini.jpg', quality=85)
    logo = Image.open(ROOT / 'assets' / 'AppIcon-1024.png').convert('RGBa').resize((96, 96), Image.LANCZOS).convert('RGBA')
    logo.save(ROOT / 'assets' / 'logo-96.png', optimize=True)


if __name__ == '__main__':
    main()
