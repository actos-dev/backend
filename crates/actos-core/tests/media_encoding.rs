//! Kaynak türüne göre WebP kodlaması: fotoğraflar kayıplı, grafikler piksel
//! piksel aynı.

#![allow(clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use actos_core::media;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

const MAX: usize = 8 * 1024 * 1024;

/// Fotoğrafa benzeyen görsel: yumuşak geçişler üstünde hafif gren.
fn foto(en: u32, boy: u32, saydam: bool) -> RgbaImage {
    RgbaImage::from_fn(en, boy, |x, y| {
        let gren = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) >> 13 & 7;
        let k = |v: u32| u8::try_from((v + gren).min(255)).unwrap_or(255);
        let alfa = if saydam { x * 255 / en } else { 255 };
        Rgba([
            k(x * 240 / en),
            k(y * 240 / boy),
            k((x + y) * 120 / en),
            k(alfa.saturating_sub(gren)),
        ])
    })
}

fn kodla(img: &RgbaImage, bicim: ImageFormat) -> Vec<u8> {
    let mut cikti = Cursor::new(Vec::new());
    let img = DynamicImage::ImageRgba8(img.clone());
    let img = if bicim == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(img.to_rgb8())
    } else {
        img
    };
    img.write_to(&mut cikti, bicim).expect("kodlanmalı");
    cikti.into_inner()
}

fn kayipli_webp(img: &RgbaImage) -> Vec<u8> {
    webp::Encoder::from_rgba(img, img.width(), img.height())
        .encode_simple(false, 95.0)
        .expect("kodlanmalı")
        .to_vec()
}

fn parca(ad: &[u8; 4], veri: &[u8]) -> Vec<u8> {
    let mut v = ad.to_vec();
    v.extend(u32::try_from(veri.len()).expect("sığmalı").to_le_bytes());
    v.extend(veri);
    if veri.len() % 2 == 1 {
        v.push(0);
    }
    v
}

/// Tek kareli animasyonlu WebP: görüntü parçaları `ANMF` içinde.
fn animasyonlu(webp: &[u8], en: u32, boy: u32) -> Vec<u8> {
    let kenar = |v: u32| (v - 1).to_le_bytes()[..3].to_vec();
    let mut vp8x = vec![0x02, 0, 0, 0];
    vp8x.extend(kenar(en));
    vp8x.extend(kenar(boy));

    let mut anmf = vec![0; 6];
    anmf.extend(kenar(en));
    anmf.extend(kenar(boy));
    anmf.extend([100, 0, 0, 0]);
    anmf.extend(&webp[12..]);

    let mut govde = b"WEBP".to_vec();
    govde.extend(parca(b"VP8X", &vp8x));
    govde.extend(parca(b"ANIM", &[0; 6]));
    govde.extend(parca(b"ANMF", &anmf));
    parca(b"RIFF", &govde)
}

/// Çıktıdaki görüntü parçasının türü.
fn kayipli_mi(webp: &[u8]) -> bool {
    let mut kalan = &webp[12..];
    while let Some((baslik, govde)) = kalan.split_first_chunk::<8>() {
        match &baslik[..4] {
            b"VP8 " => return true,
            b"VP8L" => return false,
            _ => {}
        }
        let boy = u32::from_le_bytes([baslik[4], baslik[5], baslik[6], baslik[7]]) as usize;
        kalan = &govde[boy + (boy & 1)..];
    }
    panic!("görüntü parçası yok");
}

fn coz(webp: &[u8]) -> RgbaImage {
    image::load_from_memory_with_format(webp, ImageFormat::WebP)
        .expect("çıktı çözülmeli")
        .to_rgba8()
}

fn ortalama_fark(a: &RgbaImage, b: &RgbaImage) -> u64 {
    let toplam: u64 = a
        .as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    toplam / a.as_raw().len() as u64
}

#[test]
fn fotograf_kaynaklari_kayipli_ve_cok_daha_kucuk() {
    let kaynak = foto(800, 600, false);
    for (ad, girdi) in [
        ("jpeg", kodla(&kaynak, ImageFormat::Jpeg)),
        ("kayıplı webp", kayipli_webp(&kaynak)),
        (
            "animasyonlu kayıplı webp",
            animasyonlu(&kayipli_webp(&kaynak), 800, 600),
        ),
    ] {
        let sonuc = media::process_image(&girdi, MAX).expect("kabul edilmeli");
        assert!(kayipli_mi(&sonuc.data), "{ad}: asıl");
        assert!(kayipli_mi(&sonuc.thumbnail), "{ad}: küçük resim");

        let kayipsiz = kodla(&coz(&sonuc.data), ImageFormat::WebP);
        assert!(
            sonuc.data.len() * 3 < kayipsiz.len(),
            "{ad}: {} bayt, kayıpsız {}",
            sonuc.data.len(),
            kayipsiz.len()
        );
        assert!(ortalama_fark(&coz(&sonuc.data), &kaynak) <= 6, "{ad}");
    }
}

#[test]
fn grafik_kaynaklari_piksel_piksel_ayni() {
    let kaynak = foto(300, 200, true);
    let kayipsiz_webp = kodla(&kaynak, ImageFormat::WebP);
    for (ad, girdi) in [
        ("png", kodla(&kaynak, ImageFormat::Png)),
        ("kayıpsız webp", kayipsiz_webp.clone()),
        (
            "animasyonlu kayıpsız webp",
            animasyonlu(&kayipsiz_webp, 300, 200),
        ),
    ] {
        let sonuc = media::process_image(&girdi, MAX).expect("kabul edilmeli");
        assert!(!kayipli_mi(&sonuc.data), "{ad}");
        assert!(!kayipli_mi(&sonuc.thumbnail), "{ad}: küçük resim");
        // Animasyonlu çerçeve tuvale harmanlandığı için yalnızca durağanlar.
        if !ad.starts_with("animasyonlu") {
            assert_eq!(coz(&sonuc.data), kaynak, "{ad}");
        }
    }

    // GIF 256 renkli: referans kaynak değil, GIF'in çözülmüş hâli.
    let gif = kodla(&kaynak, ImageFormat::Gif);
    let beklenen = image::load_from_memory(&gif).expect("gif").to_rgba8();
    let sonuc = media::process_image(&gif, MAX).expect("kabul edilmeli");
    assert!(!kayipli_mi(&sonuc.data));
    assert_eq!(coz(&sonuc.data), beklenen);
}

/// Kayıplı kodlamada renk kayıplı, saydamlık kayıpsız kalıyor.
#[test]
fn kayipli_kaynakta_saydamlik_korunuyor() {
    let girdi = kayipli_webp(&foto(300, 200, true));
    let cozulmus = coz(&girdi);
    let sonuc = media::process_image(&girdi, MAX).expect("kabul edilmeli");
    assert!(kayipli_mi(&sonuc.data));

    let cikti = coz(&sonuc.data);
    assert!(
        cikti
            .pixels()
            .zip(cozulmus.pixels())
            .all(|(a, b)| a[3] == b[3]),
        "alfa kanalı değişmemeli"
    );
    let kucuk = coz(&sonuc.thumbnail);
    assert!(kucuk.get_pixel(1, 100)[3] < 16);
    assert!(kucuk.get_pixel(kucuk.width() - 2, 100)[3] > 230);
}

#[test]
fn gri_tonlu_jpeg_de_kodlanabiliyor() {
    let mut cikti = Cursor::new(Vec::new());
    image::GrayImage::from_fn(64, 48, |x, _| {
        image::Luma([u8::try_from(x * 4).unwrap_or(255)])
    })
    .write_to(&mut cikti, ImageFormat::Jpeg)
    .expect("kodlanmalı");
    let sonuc = media::process_image(cikti.get_ref(), MAX).expect("kabul edilmeli");
    assert!(kayipli_mi(&sonuc.data));
}
