//! EXIF `Orientation` uygulaması ve kod çözme limitleri (issue #9).
//!
//! Beklenen köşe düzeni `image` kütüphanesinden değil, EXIF tanımından elle
//! yazıldı: aksi halde test, denetlediği dönüşümü kendisiyle karşılaştırırdı.

#![allow(clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use actos_core::{Error, media};
use image::{ImageDecoder, ImageFormat, ImageReader, Rgb, RgbImage};

const MAX: usize = 8 * 1024 * 1024;

const KIRMIZI: [u8; 3] = [220, 30, 30];
const YESIL: [u8; 3] = [30, 200, 30];
const MAVI: [u8; 3] = [30, 30, 220];
const SARI: [u8; 3] = [230, 220, 30];

/// Depolanan pikseller: sol üst, sağ üst, sol alt, sağ alt.
const DEPOLANAN: [[u8; 3]; 4] = [KIRMIZI, YESIL, MAVI, SARI];

/// Her yönelim için görüntülenmesi gereken köşeler (SÜ, SĞÜ, SA, SĞA).
const BEKLENEN: [(u8, [[u8; 3]; 4]); 8] = [
    (1, [KIRMIZI, YESIL, MAVI, SARI]),
    (2, [YESIL, KIRMIZI, SARI, MAVI]),
    (3, [SARI, MAVI, YESIL, KIRMIZI]),
    (4, [MAVI, SARI, KIRMIZI, YESIL]),
    (5, [KIRMIZI, MAVI, YESIL, SARI]),
    (6, [MAVI, KIRMIZI, SARI, YESIL]),
    (7, [SARI, YESIL, MAVI, KIRMIZI]),
    (8, [YESIL, SARI, KIRMIZI, MAVI]),
];

/// Çıktıda aranacak, yalnızca girdinin EXIF'inde bulunan iz.
const GIZLI: &[u8] = b"KONUM-41.0082N-28.9784E";

fn dort_renk(en: u32, boy: u32) -> RgbImage {
    RgbImage::from_fn(en, boy, |x, y| {
        let kose = usize::from(x >= en / 2) + 2 * usize::from(y >= boy / 2);
        Rgb(DEPOLANAN[kose])
    })
}

fn kodla(img: &RgbImage, bicim: ImageFormat) -> Vec<u8> {
    let mut cikti = Cursor::new(Vec::new());
    img.write_to(&mut cikti, bicim).expect("kodlanmalı");
    cikti.into_inner()
}

/// `Orientation` etiketi, bir GPS IFD göstericisi ve [`GIZLI`] izini taşıyan
/// küçük uçlu TIFF bloğu.
fn tiff(yonelim: u16) -> Vec<u8> {
    let mut t = b"II*\0".to_vec();
    t.extend(8u32.to_le_bytes());
    t.extend(2u16.to_le_bytes());
    for (etiket, tur, deger) in [(0x0112u16, 3u16, u32::from(yonelim)), (0x8825, 4, 38)] {
        t.extend(etiket.to_le_bytes());
        t.extend(tur.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend(deger.to_le_bytes());
    }
    t.extend(0u32.to_le_bytes());
    t.extend(GIZLI);
    t
}

/// SOI'nin hemen ardına APP1 ekler.
fn jpeg_ile(img: &RgbImage, app1: &[u8]) -> Vec<u8> {
    let jpeg = kodla(img, ImageFormat::Jpeg);
    let uzunluk = u16::try_from(app1.len() + 2).expect("APP1 sığmalı");
    let mut v = jpeg[..2].to_vec();
    v.extend([0xFF, 0xE1]);
    v.extend(uzunluk.to_be_bytes());
    v.extend(app1);
    v.extend(&jpeg[2..]);
    v
}

fn jpeg_exif(img: &RgbImage, exif: &[u8]) -> Vec<u8> {
    jpeg_ile(img, &[b"Exif\0\0".as_slice(), exif].concat())
}

fn crc32(veri: &[u8]) -> u32 {
    !veri.iter().fold(!0u32, |mut c, b| {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

/// IHDR'ın hemen ardına `eXIf` parçası ekler.
fn png_exif(img: &RgbImage, exif: &[u8]) -> Vec<u8> {
    // 8 imza + 25 IHDR.
    const IHDR_SONU: usize = 33;
    let png = kodla(img, ImageFormat::Png);
    let govde = [b"eXIf".as_slice(), exif].concat();
    let mut v = png[..IHDR_SONU].to_vec();
    v.extend(u32::try_from(exif.len()).expect("sığmalı").to_be_bytes());
    v.extend(&govde);
    v.extend(crc32(&govde).to_be_bytes());
    v.extend(&png[IHDR_SONU..]);
    v
}

fn riff_parca(ad: &[u8; 4], veri: &[u8], iddia: u32) -> Vec<u8> {
    let mut v = ad.to_vec();
    v.extend(iddia.to_le_bytes());
    v.extend(veri);
    if veri.len() % 2 == 1 {
        v.push(0);
    }
    v
}

/// Genişletilmiş (`VP8X`) WebP; `iddia`, `EXIF` parçasının başlıkta yazan boyu.
fn webp_exif_iddiali(img: &RgbImage, exif: &[u8], iddia: u32) -> Vec<u8> {
    webp_sar(&kodla(img, ImageFormat::WebP), img, exif, iddia)
}

/// Basit bir WebP'yi `VP8X` + `EXIF` kabına alır.
fn webp_sar(webp: &[u8], img: &RgbImage, exif: &[u8], iddia: u32) -> Vec<u8> {
    let mut vp8x = vec![0x08, 0, 0, 0];
    vp8x.extend(&(img.width() - 1).to_le_bytes()[..3]);
    vp8x.extend(&(img.height() - 1).to_le_bytes()[..3]);

    let mut govde = b"WEBP".to_vec();
    govde.extend(riff_parca(b"VP8X", &vp8x, 10));
    // Basit WebP: 12 baytlık RIFF başlığından sonrası tek görüntü parçası.
    govde.extend(&webp[12..]);
    govde.extend(riff_parca(b"EXIF", exif, iddia));

    let mut v = b"RIFF".to_vec();
    v.extend(u32::try_from(govde.len()).expect("sığmalı").to_le_bytes());
    v.extend(govde);
    v
}

fn webp_exif(img: &RgbImage, exif: &[u8]) -> Vec<u8> {
    webp_exif_iddiali(img, exif, u32::try_from(exif.len()).expect("sığmalı"))
}

fn kayipli_webp_exif(img: &RgbImage, exif: &[u8]) -> Vec<u8> {
    let webp = webp::Encoder::from_rgb(img, img.width(), img.height())
        .encode_simple(false, 95.0)
        .expect("kodlanmalı")
        .to_vec();
    webp_sar(
        &webp,
        img,
        exif,
        u32::try_from(exif.len()).expect("sığmalı"),
    )
}

type Kurucu = fn(&RgbImage, &[u8]) -> Vec<u8>;

const BICIMLER: [(&str, Kurucu); 4] = [
    ("jpeg", jpeg_exif),
    ("png", png_exif),
    ("webp", webp_exif),
    ("kayıplı webp", kayipli_webp_exif),
];

fn coz(webp: &[u8]) -> RgbImage {
    image::load_from_memory_with_format(webp, ImageFormat::WebP)
        .expect("çıktı çözülmeli")
        .to_rgb8()
}

/// Her çeyreğin ortasını denetler; tolerans JPEG'in kayıpları için.
fn koseler_esit(img: &RgbImage, beklenen: [[u8; 3]; 4], baglam: &str) {
    let (en, boy) = img.dimensions();
    let noktalar = [(1, 1), (3, 1), (1, 3), (3, 3)];
    for ((cx, cy), renk) in noktalar.into_iter().zip(beklenen) {
        let p = img.get_pixel(en * cx / 4, boy * cy / 4).0;
        assert!(
            p.iter().zip(renk).all(|(a, b)| a.abs_diff(b) <= 24),
            "{baglam}: çeyrek ({cx},{cy}) beklenen {renk:?}, gelen {p:?}"
        );
    }
}

fn metadata_yok(webp: &[u8]) {
    let mut cozucu = ImageReader::with_format(Cursor::new(webp), ImageFormat::WebP)
        .into_decoder()
        .expect("çıktı çözülmeli");
    assert!(cozucu.exif_metadata().expect("okunmalı").is_none());
    assert!(cozucu.xmp_metadata().expect("okunmalı").is_none());
    assert!(!webp.windows(4).any(|p| p == b"EXIF" || p == b"Exif"));
    assert!(!webp.windows(GIZLI.len()).any(|p| p == GIZLI));
}

#[test]
fn sekiz_yonelim_boyut_ve_piksel_olarak_uygulaniyor() {
    let kaynak = dort_renk(64, 48);
    for (ad, kur) in BICIMLER {
        for (yonelim, koseler) in BEKLENEN {
            let baglam = format!("{ad}, yönelim {yonelim}");
            let sonuc = media::process_image(&kur(&kaynak, &tiff(yonelim.into())), MAX)
                .unwrap_or_else(|e| panic!("{baglam}: {e:?}"));
            let boyut = if yonelim >= 5 { (48, 64) } else { (64, 48) };
            assert_eq!((sonuc.width, sonuc.height), boyut, "{baglam}");

            let asil = coz(&sonuc.data);
            assert_eq!(asil.dimensions(), boyut, "{baglam}");
            koseler_esit(&asil, koseler, &baglam);
            metadata_yok(&sonuc.data);
            metadata_yok(&sonuc.thumbnail);
        }
    }
}

#[test]
fn kucuk_resim_de_dondurulmus_gorselden_uretiliyor() {
    let girdi = jpeg_exif(&dort_renk(640, 480), &tiff(6));
    let sonuc = media::process_image(&girdi, MAX).expect("kabul edilmeli");

    let kucuk = coz(&sonuc.thumbnail);
    assert_eq!(kucuk.dimensions(), (240, 320));
    koseler_esit(&kucuk, [MAVI, KIRMIZI, SARI, YESIL], "küçük resim");
}

#[test]
fn kucultme_dondurulmus_boyutlar_uzerinden_yapiliyor() {
    let girdi = jpeg_exif(&dort_renk(3000, 1000), &tiff(8));
    let sonuc = media::process_image(&girdi, MAX).expect("kabul edilmeli");
    assert_eq!((sonuc.width, sonuc.height), (683, media::MAX_DIMENSION));
}

#[test]
fn exif_tasimayan_gorsel_degismiyor() {
    let kaynak = dort_renk(64, 48);
    for bicim in [
        ImageFormat::Jpeg,
        ImageFormat::Png,
        ImageFormat::WebP,
        ImageFormat::Gif,
    ] {
        let sonuc = media::process_image(&kodla(&kaynak, bicim), MAX).expect("kabul edilmeli");
        assert_eq!((sonuc.width, sonuc.height), (64, 48), "{bicim:?}");
        koseler_esit(&coz(&sonuc.data), DEPOLANAN, &format!("{bicim:?}"));
    }
}

fn degismeden_kabul(girdi: &[u8], baglam: &str) {
    let sonuc =
        media::process_image(girdi, MAX).unwrap_or_else(|e| panic!("{baglam} reddedildi: {e:?}"));
    assert_eq!((sonuc.width, sonuc.height), (64, 48), "{baglam}");
    koseler_esit(&coz(&sonuc.data), DEPOLANAN, baglam);
    metadata_yok(&sonuc.data);
}

#[test]
fn bozuk_exif_yuklemeyi_reddettirmiyor() {
    let saglam = tiff(6);
    let mut ifd_disarida = saglam.clone();
    ifd_disarida[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut cok_girdi = saglam.clone();
    cok_girdi[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    cok_girdi[10] = 0; // yönelim etiketini de boz
    let mut yanlis_tur = saglam.clone();
    yanlis_tur[12] = 2;

    let bozuklar: [(&str, Vec<u8>); 10] = [
        ("boş", Vec::new()),
        ("çöp", b"bu bir TIFF degil".to_vec()),
        ("yarım başlık", saglam[..6].to_vec()),
        ("yarım girdi", saglam[..15].to_vec()),
        ("IFD dosya dışında", ifd_disarida),
        ("aşırı girdi sayısı", cok_girdi),
        ("yanlış tür", yanlis_tur),
        ("yönelim 0", tiff(0)),
        ("yönelim 9", tiff(9)),
        ("yönelim 65535", tiff(u16::MAX)),
    ];
    let kaynak = dort_renk(64, 48);
    for (ad, kur) in BICIMLER {
        for (bozukluk, exif) in &bozuklar {
            degismeden_kabul(&kur(&kaynak, exif), &format!("{ad}, {bozukluk}"));
        }
    }
    degismeden_kabul(&jpeg_ile(&kaynak, b"Exif"), "kısa APP1");
}

/// Başlığı ~4 GB olduğunu söyleyen `EXIF` parçası: o boyutta bir ayırma
/// küçük bir sunucuda süreci düşürür, bu yüzden boy dosyayla sınırlanıyor.
#[test]
fn boyu_yalan_soyleyen_webp_exif_yok_sayiliyor() {
    let girdi = webp_exif_iddiali(&dort_renk(64, 48), &tiff(6), u32::MAX - 16);
    degismeden_kabul(&girdi, "yalancı EXIF boyu");
}

/// Bazı yazıcılar WebP `EXIF` parçasına JPEG'in `Exif\0\0` önekini de koyuyor.
#[test]
fn webp_exif_onekiyle_de_okunuyor() {
    let exif = [b"Exif\0\0".as_slice(), &tiff(6)].concat();
    let sonuc = media::process_image(&webp_exif(&dort_renk(64, 48), &exif), MAX).expect("kabul");
    assert_eq!((sonuc.width, sonuc.height), (48, 64));
}

/// Piksel sayısı [`media::MAX_PIXELS`] altında ama çözülmüş tamponu 256 MiB'ı
/// aşan **geçerli** bir PNG. Gövde sağlam olduğu için reddin tek sebebi bellek
/// tavanı olabilir.
#[test]
fn bellek_tavani_gecerli_gorselde_de_uygulaniyor() {
    const KENAR: u32 = 5_800; // × 8 bayt (RGBA16) ≈ 269 MB
    let mut cikti = Cursor::new(Vec::new());
    image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(KENAR, KENAR)
        .write_to(&mut cikti, ImageFormat::Png)
        .expect("kodlanmalı");
    assert!(u64::from(KENAR) * u64::from(KENAR) <= media::MAX_PIXELS);

    let hata = media::process_image(cikti.get_ref(), MAX).expect_err("tavan aşımı reddedilmeli");
    assert!(matches!(hata, Error::UnsupportedMedia(_)), "{hata:?}");
}

/// `IEND` parçasının hemen önüne (`IDAT` sonrasına) `eXIf` parçası ekler.
fn png_trailing_exif(img: &RgbImage, exif: &[u8]) -> Vec<u8> {
    // 12 baytlık `IEND`: uzunluk(4) + `IEND`(4) + CRC(4).
    const IEND_UZUNLUK: usize = 12;
    let png = kodla(img, ImageFormat::Png);
    let iend_basi = png.len() - IEND_UZUNLUK;
    let govde = [b"eXIf".as_slice(), exif].concat();
    let mut v = png[..iend_basi].to_vec();
    v.extend(u32::try_from(exif.len()).expect("sığmalı").to_be_bytes());
    v.extend(&govde);
    v.extend(crc32(&govde).to_be_bytes());
    v.extend(&png[iend_basi..]);
    v
}

/// Tüm 8 EXIF yönelimini `IDAT` sonrasındaki (trailing) PNG `eXIf` parçasından okur.
#[test]
fn png_trailing_exif_tum_yonelimleri_uygular_ve_metadatayi_temizler() {
    let kaynak = dort_renk(64, 48);
    for (yonelim, beklenen_koseler) in BEKLENEN {
        let girdi = png_trailing_exif(&kaynak, &tiff(u16::from(yonelim)));
        let sonuc = media::process_image(&girdi, MAX).expect("kabul");

        let (beklenen_en, beklenen_boy) = if yonelim >= 5 { (48, 64) } else { (64, 48) };
        assert_eq!(
            (sonuc.width, sonuc.height),
            (beklenen_en, beklenen_boy),
            "trailing PNG eXIf yönelim {yonelim}"
        );
        assert!(
            !sonuc.data.windows(GIZLI.len()).any(|w| w == GIZLI),
            "EXIF çıktıda kalmamalı (yönelim {yonelim})"
        );
        let cozulen = ImageReader::new(Cursor::new(&sonuc.data))
            .with_guessed_format()
            .expect("biçim")
            .decode()
            .expect("decode")
            .to_rgb8();
        let (en, boy) = cozulen.dimensions();
        for (i, (x, y)) in [(4, 4), (en - 5, 4), (4, boy - 5), (en - 5, boy - 5)]
            .into_iter()
            .enumerate()
        {
            let gercek = cozulen.get_pixel(x, y).0;
            let beklenen = beklenen_koseler[i];
            let fark = gercek
                .iter()
                .zip(beklenen)
                .map(|(a, b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                fark < 25,
                "trailing PNG eXIf yönelim {yonelim}, köşe {i}: beklenen {beklenen:?}, gerçek {gercek:?}"
            );
        }
    }
}

/// Boyu yalan söyleyen ya da bozuk bir trailing PNG `eXIf` parçası yüklemeyi reddetmez.
#[test]
fn bozuk_ve_yalanci_png_trailing_exif_yuklemeyi_reddetmez() {
    let kaynak = dort_renk(64, 48);
    // Optional `Exif\0\0` prefix still rotates cleanly.
    let onekli = [b"Exif\0\0".as_slice(), &tiff(6)].concat();
    let sonuc = media::process_image(&png_trailing_exif(&kaynak, &onekli), MAX).expect("kabul");
    assert_eq!((sonuc.width, sonuc.height), (48, 64));

    // Malformed garbage TIFF payload does not reject upload.
    degismeden_kabul(
        &png_trailing_exif(&kaynak, b"not-a-valid-tiff"),
        "trailing çöp eXIf",
    );

    // Trailing chunk claiming u32::MAX length does not allocate or reject upload.
    let png = kodla(&kaynak, ImageFormat::Png);
    let iend_basi = png.len() - 12;
    let mut yalanci = png[..iend_basi].to_vec();
    yalanci.extend(u32::MAX.to_be_bytes());
    yalanci.extend_from_slice(b"eXIf");
    yalanci.extend_from_slice(&tiff(6));
    yalanci.extend(0u32.to_be_bytes());
    yalanci.extend(&png[iend_basi..]);
    degismeden_kabul(&yalanci, "trailing yalancı boy eXIf");
}

#[test]
fn kenar_siniri_gecerli_gorselde_de_uygulaniyor() {
    let en = media::MAX_DIMENSION * 8 + 1;
    for bicim in [ImageFormat::Png, ImageFormat::Gif] {
        let girdi = kodla(&RgbImage::new(en, 1), bicim);
        let hata = media::process_image(&girdi, MAX).expect_err("kenar sınırı reddetmeli");
        assert!(matches!(hata, Error::UnsupportedMedia(_)), "{hata:?}");
    }
}
