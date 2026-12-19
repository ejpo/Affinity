use resvg::{tiny_skia, usvg};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, svg_path, ico_path] = args.as_slice() else {
        eprintln!("usage: icongen <in.svg> <out.ico>");
        std::process::exit(2);
    };

    let svg = std::fs::read(svg_path).expect("read svg");
    let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).expect("parse svg");

    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16u32, 20, 24, 32, 40, 48, 64, 128, 256] {
        let mut pixmap = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / tree.size().width();
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());

        // tiny-skia stores premultiplied alpha; ICO wants straight RGBA.
        let rgba: Vec<u8> = pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let image = ico::IconImage::from_rgba_data(size, size, rgba);
        dir.add_entry(ico::IconDirEntry::encode(&image).expect("encode"));

        if size == 256 {
            let png = std::path::Path::new(ico_path).with_extension("png");
            pixmap.save_png(png).expect("write png");
        }
    }
    dir.write(std::fs::File::create(ico_path).expect("create ico")).expect("write ico");
    println!("wrote {ico_path}");
}
