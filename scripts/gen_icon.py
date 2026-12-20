"""从图标母版生成 BT Wind 桌面应用图标资源。

母版（已纳入版本管理）：
    assets/icon_master.png —— 1024×1024 RGBA、透明底、四周 3% 安全留白的圆角蓝色徽章
    与白色「风 + 下载箭头」符号。

产物：
    assets/icon.png      512×512 PNG（文档、商店与预览用）
    assets/icon.ico      16/24/32/48/64/128/256 多尺寸 Windows 图标（窗口、任务栏与 exe 资源）
    assets/icon_128.rgba 128×128 原始 RGBA（egui 窗口图标，经 include_bytes! 内嵌）

运行方式：
    python scripts/gen_icon.py
"""

from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
MASTER_SIZE = 1024
ICO_SIZES = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]


def load_master() -> Image.Image:
    master = Image.open(ASSETS / "icon_master.png").convert("RGBA")
    if master.size != (MASTER_SIZE, MASTER_SIZE):
        raise SystemExit(
            f"icon_master.png 需要是 {MASTER_SIZE}×{MASTER_SIZE}，当前为 {master.size}"
        )
    return master


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    master = load_master()

    # 独立缩放每个尺寸，避免直接由小尺寸拉伸导致边缘发糊。
    icon_512 = master.resize((512, 512), Image.LANCZOS)
    icon_512.save(ASSETS / "icon.png", optimize=True)

    # Pillow 的 ICO 编码器会按 sizes 逐个高质量缩放并写入 PNG 压缩帧。
    master.save(ASSETS / "icon.ico", format="ICO", sizes=ICO_SIZES)

    small = master.resize((128, 128), Image.LANCZOS)
    (ASSETS / "icon_128.rgba").write_bytes(small.tobytes())

    print(
        f"icon generated: icon.png (512), icon.ico {ICO_SIZES}, icon_128.rgba ({len(small.tobytes())} bytes)"
    )


if __name__ == "__main__":
    main()