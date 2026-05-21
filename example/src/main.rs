use std::{fs::File, io::Write};

use rand::RngExt;
use voxlap_vxl::{VxlColor, VxlColorSet, VxlMap, VxlState};

fn main() {
    let Some(command) = std::env::args().nth(1) else {
        help();
        return;
    };

    match command.as_str() {
        "mapgen" => mapgen(),
        _ => help(),
    }
}

fn help() {
    println!("example [command]");
    println!();
    println!("Available commands:");
    println!("- mapgen");
}

fn mapgen() {
    let color_set = VxlColorSet::color_func(|x, y, z| {
        let veins = ((x * 17) ^ (y * 31) ^ (z * 47)).wrapping_mul(0x45d9f3b);
        let pulse = ((x * x + y * y + z * 19) as f32).sin();
        let swirl = (((x - y) as f32 * 0.11) + (z as f32 * 0.27)).sin();

        let fade = z as f32 / 63.0;
        let r =
            (255.0 + ((120.0 + pulse * 80.0 + ((veins >> 3) & 63) as f32) - 255.0) * fade) as u8;
        let g = (255.0 + ((20.0 + swirl.abs() * 55.0 + ((veins >> 11) & 31) as f32) - 255.0) * fade)
            as u8;
        let b = (255.0
            + ((90.0 + (pulse * swirl).abs() * 140.0 + ((veins >> 19) & 63) as f32) - 255.0) * fade)
            as u8;

        let shade = if (veins & 7) == 0 {
            0xff
        } else {
            (0x70 + ((veins >> 24) & 0x3f)) as u8
        };

        VxlColor::new(r, g, b, shade)
    });

    let mut map = VxlMap::new_flat_at_z(63, &color_set);
    let mut rng = rand::rng();

    for _ in 0..2048 {
        let solid = rng.random_bool(0.5);

        let x_start = rng.random_range(0..voxlap_vxl::VSID) as i32;
        let y_start = rng.random_range(0..voxlap_vxl::VSID) as i32;
        let z_start = rng.random_range(0..voxlap_vxl::MAXZDIM) as i32;
        let x_end = i32::min(
            x_start + rng.random_range(0..32) as i32,
            voxlap_vxl::VSID as i32,
        );
        let y_end = i32::min(
            y_start + rng.random_range(0..32) as i32,
            voxlap_vxl::VSID as i32,
        );
        let z_end = i32::min(
            z_start + rng.random_range(0..32) as i32,
            voxlap_vxl::MAXZDIM as i32,
        );

        map.set_rect(
            x_start, x_end, y_start, y_end, z_start, z_end, &color_set, solid,
        );
    }

    let mut file =
        File::create("out/mapgen.vxl").expect("Couldn't open out/mapgen.vxl for writing");
    map.write_columns(&mut file)
        .expect("Couldn't write map data");
}
