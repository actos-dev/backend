//! Gömülü ICC profili: geniş gamut görseller sRGB'ye çevrilir, gerisi değişmez
//! ve çıktıda profil dahil hiçbir metadata kalmaz.
//!
//! Beklenen renkler dönüştürücüden değil, yayımlanmış Display P3 → sRGB (D65)
//! matrisinden hesaplanıyor.

#![allow(clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use actos_core::media::{self, ProcessedImage};
use image::{
    DynamicImage, ExtendedColorType, ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage,
    codecs::{gif::GifEncoder, jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder},
};
use moxcms::ColorProfile;

const MAX: usize = 16 * 1024 * 1024;

/// Kare yama kenarı; küçük resimde de örneklenecek kadar geniş.
const YAMA: u32 = 64;

/// Display P3 uzayında referans renkler (ten, doygun ana renkler, griler).
const RENKLER: [[u8; 3]; 8] = [
    [200, 100, 50],
    [255, 0, 0],
    [0, 255, 0],
    [60, 120, 180],
    [128, 128, 128],
    [255, 255, 255],
    [0, 0, 0],
    [230, 180, 150],
];

/// Kayıpsız yolda izin verilen kanal farkı (8 bit, yuvarlama).
const KAYIPSIZ_TOLERANS: u8 = 2;
/// JPEG + kayıplı WebP yolunda düz yama ortasında izin verilen kanal farkı.
const KAYIPLI_TOLERANS: u8 = 6;

fn dogrusal(v: u8) -> f64 {
    let v = f64::from(v) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn srgb_egrisi(l: f64) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let v = if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

fn p3ten_srgbye(renk: [u8; 3]) -> [u8; 3] {
    const M: [[f64; 3]; 3] = [
        [1.224_940_1, -0.224_940_4, 0.0],
        [-0.042_056_9, 1.042_057_1, 0.0],
        [-0.019_637_6, -0.078_636_1, 1.098_273_5],
    ];
    let l = renk.map(dogrusal);
    M.map(|s| srgb_egrisi(s[0] * l[0] + s[1] * l[1] + s[2] * l[2]))
}

fn p3() -> Vec<u8> {
    ColorProfile::new_display_p3().encode().expect("profil")
}

fn srgb() -> Vec<u8> {
    ColorProfile::new_srgb().encode().expect("profil")
}

fn yamalar() -> RgbImage {
    RgbImage::from_fn(YAMA * 8, YAMA, |x, _| Rgb(RENKLER[(x / YAMA) as usize]))
}

fn yaz(
    mut kodlayici: impl ImageEncoder,
    pikseller: &[u8],
    (en, boy): (u32, u32),
    tur: ExtendedColorType,
    icc: Option<&[u8]>,
) {
    if let Some(icc) = icc {
        kodlayici.set_icc_profile(icc.to_vec()).expect("icc");
    }
    kodlayici
        .write_image(pikseller, en, boy, tur)
        .expect("kodlanmalı");
}

fn png(img: &DynamicImage, icc: Option<&[u8]>) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    let boyut = (img.width(), img.height());
    yaz(
        PngEncoder::new(&mut c),
        img.as_bytes(),
        boyut,
        img.color().into(),
        icc,
    );
    c.into_inner()
}

fn jpeg(img: &RgbImage, icc: Option<&[u8]>) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    yaz(
        JpegEncoder::new_with_quality(&mut c, 100),
        img,
        img.dimensions(),
        ExtendedColorType::Rgb8,
        icc,
    );
    c.into_inner()
}

fn kayipsiz_webp(img: &RgbImage, icc: Option<&[u8]>) -> Vec<u8> {
    let mut c = Cursor::new(Vec::new());
    yaz(
        WebPEncoder::new_lossless(&mut c),
        img,
        img.dimensions(),
        ExtendedColorType::Rgb8,
        icc,
    );
    c.into_inner()
}

fn riff_parca(ad: &[u8; 4], veri: &[u8]) -> Vec<u8> {
    let mut v = ad.to_vec();
    v.extend(u32::try_from(veri.len()).expect("sığmalı").to_le_bytes());
    v.extend(veri);
    v.resize(v.len() + veri.len() % 2, 0);
    v
}

/// Kayıplı WebP'yi `VP8X` kabına alıp verilen metadata parçalarını ekler.
fn kayipli_webp(img: &RgbImage, parcalar: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let (en, boy) = img.dimensions();
    let duz = webp::Encoder::from_rgb(img, en, boy)
        .encode_simple(false, 100.0)
        .expect("kodlanmalı");
    let kenar = |v: u32| (v - 1).to_le_bytes()[..3].to_vec();
    // Bayraklar yalnızca gerçekten eklenen parçalar için.
    let bayrak = parcalar.iter().fold(0, |b, (ad, _)| {
        b | match *ad {
            b"ICCP" => 0x20,
            b"EXIF" => 0x08,
            _ => 0x04,
        }
    });
    let mut vp8x = vec![bayrak, 0, 0, 0];
    vp8x.extend(kenar(en));
    vp8x.extend(kenar(boy));

    let mut govde = b"WEBP".to_vec();
    govde.extend(riff_parca(b"VP8X", &vp8x));
    for (ad, veri) in parcalar.iter().filter(|(ad, _)| *ad == b"ICCP") {
        govde.extend(riff_parca(ad, veri));
    }
    govde.extend(&duz[12..]);
    for (ad, veri) in parcalar.iter().filter(|(ad, _)| *ad != b"ICCP") {
        govde.extend(riff_parca(ad, veri));
    }

    let mut v = b"RIFF".to_vec();
    v.extend(u32::try_from(govde.len()).expect("sığmalı").to_le_bytes());
    v.extend(govde);
    v
}

fn isle(bytes: &[u8]) -> ProcessedImage {
    media::process_image(bytes, MAX).expect("yükleme reddedilmemeli")
}

fn coz(webp: &[u8]) -> RgbaImage {
    image::load_from_memory(webp)
        .expect("geçerli WebP")
        .to_rgba8()
}

fn en_buyuk_fark(a: [u8; 3], b: Rgba<u8>) -> u8 {
    a.iter()
        .zip(b.0)
        .map(|(a, b)| a.abs_diff(b))
        .max()
        .unwrap_or(0)
}

/// Asıl görselde ve küçük resimde her yamanın ortası beklenen renge yakın mı?
fn p3_gorunumu_korunuyor(kaynak: &[u8], tolerans: u8, ad: &str) {
    let cikti = isle(kaynak);
    for webp in [&cikti.data, &cikti.thumbnail] {
        let img = coz(webp);
        let yama = img.width() / 8;
        for (i, renk) in (0u32..).zip(RENKLER) {
            let beklenen = p3ten_srgbye(renk);
            let gelen = *img.get_pixel(i * yama + yama / 2, img.height() / 2);
            assert!(
                en_buyuk_fark(beklenen, gelen) <= tolerans,
                "{ad}: P3 {renk:?} → beklenen {beklenen:?}, gelen {gelen:?}"
            );
        }
    }
}

#[test]
fn matris_oracle_gamut_farkini_goruyor() {
    // Dönüşüm atlansaydı testler geçmesin: ham değerler toleransın çok dışında.
    let fark = en_buyuk_fark(p3ten_srgbye([200, 100, 50]), Rgba([200, 100, 50, 255]));
    assert!(fark > 2 * KAYIPLI_TOLERANS, "{fark}");
}

#[test]
fn display_p3_her_bicimde_ayni_gorunuyor() {
    let img = yamalar();
    let icc = p3();
    let dinamik = DynamicImage::ImageRgb8(img.clone());
    p3_gorunumu_korunuyor(&png(&dinamik, Some(&icc)), KAYIPSIZ_TOLERANS, "png");
    p3_gorunumu_korunuyor(
        &kayipsiz_webp(&img, Some(&icc)),
        KAYIPSIZ_TOLERANS,
        "kayıpsız webp",
    );
    p3_gorunumu_korunuyor(&jpeg(&img, Some(&icc)), KAYIPLI_TOLERANS, "jpeg");
    p3_gorunumu_korunuyor(
        &kayipli_webp(&img, &[(b"ICCP", &icc)]),
        KAYIPLI_TOLERANS,
        "kayıplı webp",
    );
}

#[test]
fn on_alti_bit_ve_saydam_png_de_donusuyor() {
    let icc = p3();
    let onalti = DynamicImage::ImageRgb8(yamalar()).to_rgb16();
    p3_gorunumu_korunuyor(
        &png(&DynamicImage::ImageRgb16(onalti), Some(&icc)),
        KAYIPSIZ_TOLERANS,
        "16 bit png",
    );

    let saydam = RgbaImage::from_pixel(8, 8, Rgba([200, 100, 50, 77]));
    let cikti = isle(&png(&DynamicImage::ImageRgba8(saydam), Some(&icc)));
    let piksel = *coz(&cikti.data).get_pixel(4, 4);
    assert!(
        en_buyuk_fark(p3ten_srgbye([200, 100, 50]), piksel) <= KAYIPSIZ_TOLERANS,
        "{piksel:?}"
    );
    assert_eq!(piksel.0[3], 77, "alfa renk dönüşümünden etkilenmemeli");
}

#[test]
fn gif_profili_de_uygulaniyor() {
    let mut gif = Vec::new();
    GifEncoder::new(&mut gif)
        .encode(&[200, 100, 50].repeat(64), 8, 8, ExtendedColorType::Rgb8)
        .expect("kodlanmalı");
    // Uygulama uzantısı, varsa genel renk tablosundan hemen sonra.
    let bayrak = gif[10];
    let konum = 13
        + if bayrak & 0x80 == 0 {
            0
        } else {
            3 << ((bayrak & 7) + 1)
        };
    let mut uzanti = b"\x21\xff\x0bICCRGBG1012".to_vec();
    for blok in p3().chunks(255) {
        uzanti.push(u8::try_from(blok.len()).expect("≤255"));
        uzanti.extend(blok);
    }
    uzanti.push(0);
    gif.splice(konum..konum, uzanti);

    let piksel = *coz(&isle(&gif).data).get_pixel(4, 4);
    assert!(
        en_buyuk_fark(p3ten_srgbye([200, 100, 50]), piksel) <= KAYIPSIZ_TOLERANS,
        "{piksel:?}"
    );
}

#[test]
fn gri_profil_gri_goruntuye_uygulaniyor() {
    let icc = ColorProfile::new_gray_with_gamma(1.8)
        .encode()
        .expect("profil");
    let gri = image::GrayImage::from_pixel(8, 8, image::Luma([64]));
    let cikti = isle(&png(&DynamicImage::ImageLuma8(gri), Some(&icc)));
    let beklenen = srgb_egrisi((64.0_f64 / 255.0).powf(1.8));
    let piksel = *coz(&cikti.data).get_pixel(4, 4);
    assert!(
        en_buyuk_fark([beklenen; 3], piksel) <= KAYIPSIZ_TOLERANS,
        "beklenen {beklenen}, gelen {piksel:?}"
    );
}

#[test]
fn srgb_ve_profilsiz_gorsel_degismiyor() {
    let img = RgbImage::from_fn(96, 96, |x, y| {
        Rgb([
            u8::try_from(x * 2).expect("sığmalı"),
            u8::try_from(y * 2).expect("sığmalı"),
            u8::try_from(x + y).expect("sığmalı"),
        ])
    });
    let dinamik = DynamicImage::ImageRgb8(img.clone());
    let profilsiz = png(&dinamik, None);
    assert_eq!(coz(&isle(&profilsiz).data), dinamik.to_rgba8());

    // sRGB profilli çıktı, profilsizin bayt bayt aynısı.
    let icc = srgb();
    let bicimler = [
        (profilsiz, png(&dinamik, Some(&icc))),
        (jpeg(&img, None), jpeg(&img, Some(&icc))),
        (kayipsiz_webp(&img, None), kayipsiz_webp(&img, Some(&icc))),
    ];
    for (yalin, profilli) in bicimler {
        assert_ne!(yalin, profilli, "profil kaynağa gerçekten yazılmalı");
        let (a, b) = (isle(&yalin), isle(&profilli));
        assert_eq!(a.data, b.data);
        assert_eq!(a.thumbnail, b.thumbnail);
    }
}

fn png_parca(ad: &[u8; 4], veri: &[u8]) -> Vec<u8> {
    let mut crc = u32::MAX;
    for &b in ad.iter().chain(veri) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    let mut v = u32::try_from(veri.len())
        .expect("sığmalı")
        .to_be_bytes()
        .to_vec();
    v.extend(ad);
    v.extend(veri);
    v.extend((!crc).to_be_bytes());
    v
}

fn iccp(yontem: u8, akis: &[u8]) -> Vec<u8> {
    let mut veri = b"icc\0".to_vec();
    veri.push(yontem);
    veri.extend(akis);
    png_parca(b"iCCP", &veri)
}

/// İmza (8) + `IHDR` (25) sonrasına parça ekler.
fn ihdrden_sonra(mut png: Vec<u8>, parcalar: &[u8]) -> Vec<u8> {
    png.splice(33..33, parcalar.iter().copied());
    png
}

#[test]
fn bozuk_profil_yuklemeyi_reddettirmiyor() {
    let img = yamalar();
    let dinamik = DynamicImage::ImageRgb8(img.clone());
    let beklenen = dinamik.to_rgba8();
    let gecerli = p3();

    let mut devasa_etiket_sayisi = gecerli.clone();
    devasa_etiket_sayisi[128..132].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut yanlis_etiket_konumu = gecerli.clone();
    for giris in yanlis_etiket_konumu[132..192].chunks_mut(12) {
        giris[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    }
    // Sınırın üstünde: içeriği geçerli P3 olsa da yok sayılıyor.
    let mut asiri_buyuk = gecerli.clone();
    asiri_buyuk.resize(5 * 1024 * 1024, 0);
    let gri = ColorProfile::new_gray_with_gamma(1.8)
        .encode()
        .expect("profil");

    let profiller: [(&str, Vec<u8>); 6] = [
        ("çöp", vec![0xAB; 600]),
        ("kesik", gecerli[..100].to_vec()),
        ("devasa etiket sayısı", devasa_etiket_sayisi),
        ("yanlış etiket konumu", yanlis_etiket_konumu),
        ("aşırı büyük", asiri_buyuk),
        ("RGB görselde gri profil", gri),
    ];
    let mut kaynaklar: Vec<(String, Vec<u8>)> = Vec::new();
    for (ad, icc) in &profiller {
        kaynaklar.push((format!("png {ad}"), png(&dinamik, Some(icc))));
        kaynaklar.push((format!("webp {ad}"), kayipsiz_webp(&img, Some(icc))));
    }

    let duz = png(&dinamik, None);
    let saglam_akis = fdeflate::compress_to_vec(&gecerli);
    for (ad, parcalar) in [
        ("bozuk zlib", iccp(0, b"zlib degil")),
        ("kesik zlib", iccp(0, &saglam_akis[..saglam_akis.len() / 2])),
        ("bilinmeyen yöntem", iccp(7, &saglam_akis)),
        ("adsız", png_parca(b"iCCP", &[0xFF; 100])),
        ("boş", png_parca(b"iCCP", &[])),
    ] {
        kaynaklar.push((format!("png {ad}"), ihdrden_sonra(duz.clone(), &parcalar)));
    }

    for (ad, kaynak) in kaynaklar {
        let cikti = media::process_image(&kaynak, MAX).unwrap_or_else(|e| panic!("{ad}: {e}"));
        assert_eq!(coz(&cikti.data), beklenen, "{ad}: pikseller değişmemeli");
    }

    // Yinelenen ya da görüntü verisinden sonra gelen `iCCP` de reddettirmiyor.
    let parca = iccp(0, &saglam_akis);
    let _ = isle(&ihdrden_sonra(duz.clone(), &parca.repeat(2)));
    let mut gec = duz.clone();
    let iend = gec.len() - 12;
    gec.splice(iend..iend, parca);
    assert_eq!(coz(&isle(&gec).data), beklenen);

    // JPEG: parça sıra numarası tutarsız (`ICC_PROFILE\0`, 2/1).
    let mut bozuk_jpeg = jpeg(&img, Some(&gecerli));
    let konum = bozuk_jpeg
        .windows(12)
        .position(|w| w == b"ICC_PROFILE\0")
        .expect("ICC parçası");
    bozuk_jpeg[konum + 12] = 2;
    assert_eq!(isle(&bozuk_jpeg).data, isle(&jpeg(&img, None)).data);

    // WebP: `ICCP` dosyadan büyük bir boy iddia ediyor.
    let mut yalanci = kayipli_webp(&img, &[(b"ICCP", &gecerli)]);
    let konum = yalanci.windows(4).position(|w| w == b"ICCP").expect("ICCP");
    yalanci[konum + 4..konum + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    // Kap bozuk olduğu için çözücü reddedebilir; panik ya da dev bir ayırma yok.
    let _ = media::process_image(&yalanci, MAX);
}

/// JPEG'de `SOI`'den hemen sonra bir `APPn`/`COM` parçası.
fn jpeg_parca(isaret: u8, veri: &[u8]) -> Vec<u8> {
    let mut v = vec![0xFF, isaret];
    v.extend(
        u16::try_from(veri.len() + 2)
            .expect("sığmalı")
            .to_be_bytes(),
    );
    v.extend(veri);
    v
}

/// Çıktıda yalnızca görüntü parçaları var ve sızdırılmaması gereken metin yok.
fn metadata_yok(webp: &[u8], ad: &str) {
    let mut kalan = &webp[12..];
    while let Some((baslik, veri)) = kalan.split_first_chunk::<8>() {
        let [a, b, c, d, boy @ ..] = *baslik;
        let tur = [a, b, c, d];
        assert!(
            [b"VP8 ", b"VP8L", b"VP8X", b"ALPH"].contains(&&tur),
            "{ad}: {} parçası sızdı",
            String::from_utf8_lossy(&tur)
        );
        let boy = u32::from_le_bytes(boy) as usize;
        kalan = veri.get(boy + boy % 2..).unwrap_or_default();
    }
    for iz in [
        &b"GIZLI"[..],
        b"Exif",
        b"ICC_PROFILE",
        b"Photoshop",
        b"xmpmeta",
        b"acsp",
    ] {
        assert!(
            !webp.windows(iz.len()).any(|w| w == iz),
            "{ad}: {} sızdı",
            String::from_utf8_lossy(iz)
        );
    }
}

#[test]
fn ciktida_profil_dahil_hic_metadata_yok() {
    let img = yamalar();
    let icc = p3();
    let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0GIZLI-GPS";
    let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>GIZLI-XMP</x:xmpmeta>";

    let mut foto = jpeg(&img, Some(&icc));
    let mut ekler = jpeg_parca(0xE1, exif);
    ekler.extend(jpeg_parca(0xE1, xmp));
    ekler.extend(jpeg_parca(0xED, b"Photoshop 3.0\x008BIMGIZLI-IPTC"));
    ekler.extend(jpeg_parca(0xFE, b"GIZLI-YORUM"));
    foto.splice(2..2, ekler);

    let mut ekran = png_parca(b"eXIf", &exif[6..]);
    ekran.extend(png_parca(b"tEXt", b"Comment\0GIZLI-YORUM"));
    ekran.extend(png_parca(
        b"iTXt",
        b"XML:com.adobe.xmp\0\0\0\0\0<x:xmpmeta>GIZLI-XMP</x:xmpmeta>",
    ));
    let ekran = ihdrden_sonra(
        png(&DynamicImage::ImageRgb8(img.clone()), Some(&icc)),
        &ekran,
    );

    let webp = kayipli_webp(&img, &[(b"ICCP", &icc), (b"EXIF", exif), (b"XMP ", xmp)]);

    for (ad, kaynak) in [("jpeg", foto), ("png", ekran), ("webp", webp)] {
        let cikti = isle(&kaynak);
        metadata_yok(&cikti.data, ad);
        metadata_yok(&cikti.thumbnail, ad);
    }
}
