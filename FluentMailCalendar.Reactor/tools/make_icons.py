"""Genera el icono de la app y los recursos del paquete MSIX para la Microsoft Store.

Uso (necesita Pillow):

    python tools/make_icons.py assets/icon-source.png

Parte de una imagen con fondo transparente y recrea, centrado y sin deformar:
- assets/AppIcon.ico: icono del ejecutable y de la ventana (16 a 256 px).
- package/Assets: logotipos del manifiesto en todas sus escalas y tamaños.
- package/StoreListing: imágenes cuadradas para la ficha de la Store.
"""

import pathlib
import sys

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCALES = [100, 125, 150, 200, 400]
TARGET_SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256]
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 256]


def load(path):
    image = Image.open(path).convert('RGBA')
    # Los bordes del dibujo traen restos casi invisibles (alfa 1 o 2) que ensucian el recorte.
    alpha = image.getchannel('A').point(lambda value: 0 if value < 8 else value)
    image.putalpha(alpha)
    return image.crop(alpha.getbbox())


def resize(image, width, height):
    # En premultiplicado, para que los bordes no se oscurezcan al reducir.
    return image.convert('RGBa').resize((width, height), Image.LANCZOS).convert('RGBA')


def place(art, width, height, fill):
    """Centra el dibujo en un lienzo transparente; `fill` es la parte del lado útil que ocupa."""
    scale = min(width * fill / art.width, height * fill / art.height)
    size = (max(1, round(art.width * scale)), max(1, round(art.height * scale)))
    canvas = Image.new('RGBA', (width, height), (0, 0, 0, 0))
    canvas.alpha_composite(resize(art, *size), ((width - size[0]) // 2, (height - size[1]) // 2))
    return canvas


def save(image, path):
    path.parent.mkdir(parents=True, exist_ok=True)
    image.save(path, optimize=True)


def main(source):
    art = load(source)
    assets = ROOT / 'package' / 'Assets'
    # Logotipos del manifiesto: nombre, tamaño a escala 100 y cuánto ocupa el dibujo.
    logos = [
        ('Square44x44Logo', (44, 44), 0.92),
        ('Square71x71Logo', (71, 71), 0.78),
        ('Square150x150Logo', (150, 150), 0.66),
        ('Wide310x150Logo', (310, 150), 0.62),
        ('Square310x310Logo', (310, 310), 0.62),
        ('StoreLogo', (50, 50), 0.92),
        ('SplashScreen', (620, 300), 0.5),
    ]
    for name, (width, height), fill in logos:
        for scale in SCALES:
            size = (round(width * scale / 100), round(height * scale / 100))
            save(place(art, *size, fill), assets / f'{name}.scale-{scale}.png')
    # Barra de tareas, menú Inicio y Explorador: el dibujo ocupa todo el cuadrado, sin placa de color.
    for size in TARGET_SIZES:
        icon = place(art, size, size, 1.0)
        for suffix in ('', '_altform-unplated', '_altform-lightunplated'):
            save(icon, assets / f'Square44x44Logo.targetsize-{size}{suffix}.png')

    listing = ROOT / 'package' / 'StoreListing'
    for size in (300, 1080, 2160):
        save(place(art, size, size, 0.86), listing / f'AppIcon-{size}.png')

    icons = [place(art, size, size, 1.0) for size in ICO_SIZES]
    ico = ROOT / 'assets' / 'AppIcon.ico'
    ico.parent.mkdir(parents=True, exist_ok=True)
    icons[-1].save(ico, sizes=[(size, size) for size in ICO_SIZES], append_images=icons[:-1])
    save(place(art, 1024, 1024, 1.0), ROOT / 'assets' / 'AppIcon-1024.png')
    print('Iconos generados en', assets.parent, 'y', ico)


if __name__ == '__main__':
    main(sys.argv[1] if len(sys.argv) > 1 else ROOT / 'assets' / 'icon-source.png')
