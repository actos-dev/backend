//! Gömülü ICC profilinden sRGB'ye renk dönüşümü.
//!
//! Çıktıda profil taşınmıyor (metadata'sız yeniden kodlama), bu yüzden
//! profilin anlattığı renkler piksellere işlenmek zorunda; yoksa Display P3
//! bir telefon fotoğrafı sRGB gibi okunup solgun görünüyor.
//!
//! Profil kullanıcı girdisi ve **hiçbir zaman** yüklemeyi reddettirmiyor:
//! okunamayan, bozuk, çok büyük ya da görselin renk uzayıyla uyuşmayan profil
//! yok sayılıyor ve pikseller olduğu gibi kalıyor.

use std::panic::{AssertUnwindSafe, catch_unwind};

use image::{DynamicImage, ImageDecoder};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformExecutor, TransformOptions};

use super::{png_parcalari, webp_parcasi};

/// İşlenen azami profil boyu (açılmış hâliyle). Ekran ve kamera profilleri
/// birkaç KB, tablo tabanlı RGB profilleri en çok birkaç MB.
const MAX_ICC_BYTES: usize = 4 * 1024 * 1024;

/// Bir seferde dönüştürülen piksel sayısı. Dönüşüm ayrı kaynak ve hedef
/// istiyor; küçük bir ara tampon, görselin ikinci bir kopyasını ayırmayı önlüyor.
const DILIM_PIKSEL: usize = 4096;

/// sRGB sayılma eşiği (8 bit). Dağıtımdaki sRGB profilleri birbirinden
/// yuvarlama kadar ayrışıyor; geniş gamut profillerde fark onlarca basamak.
const SRGB_ESIGI: u8 = 2;

/// Kaynak dosyanın gömülü ICC profilini okur.
///
/// PNG ve WebP'de çözücünün `icc_profile()`'ı kullanılmıyor: WebP'ninki
/// başlığın iddia ettiği boyda (4 GB'a kadar) ayırıyor, PNG'ninki 256 MiB'a
/// kadar açılmış olabilen profilin ikinci bir kopyasını alıyor. JPEG ve GIF'te
/// profil dosyadaki baytlardan birleştiriliyor, yani boyu dosya ile sınırlı.
pub(super) fn gomulu_profil(
    bytes: &[u8],
    mime: &str,
    cozucu: &mut impl ImageDecoder,
) -> Option<Vec<u8>> {
    let profil = match mime {
        "image/png" => png_profili(bytes),
        "image/webp" => webp_parcasi(bytes, *b"ICCP")
            .filter(|p| p.len() <= MAX_ICC_BYTES)
            .map(<[u8]>::to_vec),
        _ => cozucu.icc_profile().ok().flatten(),
    };
    profil.filter(|p| p.len() <= MAX_ICC_BYTES)
}

/// `iCCP`: profil adı (1–79 bayt), NUL, sıkıştırma yöntemi (0), zlib akışı.
fn png_profili(bytes: &[u8]) -> Option<Vec<u8>> {
    let (_, veri) = png_parcalari(bytes)?
        // `iCCP` yalnızca görüntü verisinden önce geçerli.
        .take_while(|(ad, _)| ad != b"IDAT")
        .find(|(ad, _)| ad == b"iCCP")?;
    let ad_sonu = veri.iter().take(80).position(|&b| b == 0)?;
    let [0, akis @ ..] = veri.get(ad_sonu + 1..)? else {
        return None;
    };
    fdeflate::decompress_to_vec_bounded(akis, MAX_ICC_BYTES).ok()
}

/// Pikselleri `icc` profilinin uzayından sRGB'ye yerinde çevirir. Alfa korunur.
///
/// Profil kullanılamıyorsa ya da zaten sRGB ile aynıysa görsele dokunulmaz.
pub(super) fn srgbye_cevir(gorsel: &mut DynamicImage, icc: &[u8]) {
    // Ayrıştırıcı güvensiz girdi görüyor: içindeki bir panik yüklemeyi
    // düşürmemeli. Pikseller ancak profil ayrıştırılıp deneme dönüşümü geçtikten
    // sonra yazılıyor.
    let sonuc = catch_unwind(AssertUnwindSafe(|| cevir(gorsel, icc)));
    if sonuc.is_err() {
        tracing::warn!("ICC profile made the colour converter panic; profile ignored");
    }
}

fn cevir(gorsel: &mut DynamicImage, icc: &[u8]) -> Option<()> {
    let kaynak = ColorProfile::new_from_slice(icc).ok()?;
    let gri = !gorsel.color().has_color();
    // CMYK gibi uzaylar buraya RGB'ye çevrilmiş piksellerle geliyor; profil o
    // pikselleri artık anlatmıyor.
    let beklenen = if gri {
        DataColorSpace::Gray
    } else {
        DataColorSpace::Rgb
    };
    if kaynak.color_space != beklenen {
        return None;
    }

    let mut hedef = ColorProfile::new_srgb();
    if gri {
        let egri = hedef.red_trc.take();
        hedef = ColorProfile::new_gray_with_gamma(2.2);
        hedef.gray_trc = egri;
    }
    if srgb_ile_ayni(&kaynak, &hedef, gri)? {
        return Some(());
    }

    let secenek = TransformOptions::default();
    let kur8 = |duzen| {
        kaynak
            .create_transform_8bit(duzen, &hedef, duzen, secenek)
            .ok()
    };
    let kur16 = |duzen| {
        kaynak
            .create_transform_16bit(duzen, &hedef, duzen, secenek)
            .ok()
    };

    match gorsel {
        DynamicImage::ImageLuma8(g) => dilimle(g, 1, &*kur8(Layout::Gray)?),
        DynamicImage::ImageLumaA8(g) => dilimle(g, 2, &*kur8(Layout::GrayAlpha)?),
        DynamicImage::ImageRgb8(g) => dilimle(g, 3, &*kur8(Layout::Rgb)?),
        DynamicImage::ImageRgba8(g) => dilimle(g, 4, &*kur8(Layout::Rgba)?),
        DynamicImage::ImageLuma16(g) => dilimle(g, 1, &*kur16(Layout::Gray)?),
        DynamicImage::ImageLumaA16(g) => dilimle(g, 2, &*kur16(Layout::GrayAlpha)?),
        DynamicImage::ImageRgb16(g) => dilimle(g, 3, &*kur16(Layout::Rgb)?),
        DynamicImage::ImageRgba16(g) => dilimle(g, 4, &*kur16(Layout::Rgba)?),
        // Kabul edilen dört biçim kayan noktalı piksel üretmiyor.
        _ => None,
    }
}

/// Profil, renk küpünden alınan örneklerde sRGB ile aynı sonucu mu veriyor?
///
/// Profil adına ya da baytlarına bakmak yetmiyor: sRGB'nin onlarca farklı
/// gömülü sürümü var. Aynıysa dönüşüm atlanıyor ki sRGB görseller yuvarlama
/// yüzünden bile değişmesin.
fn srgb_ile_ayni(kaynak: &ColorProfile, hedef: &ColorProfile, gri: bool) -> Option<bool> {
    let (duzen, ornekler): (Layout, Vec<u8>) = if gri {
        (Layout::Gray, (0..=u8::MAX).collect())
    } else {
        let basamaklar = || (0..=u8::MAX).step_by(15);
        let kup = basamaklar()
            .flat_map(|r| basamaklar().flat_map(move |g| basamaklar().flat_map(move |b| [r, g, b])))
            .collect();
        (Layout::Rgb, kup)
    };
    let donusum = kaynak
        .create_transform_8bit(duzen, hedef, duzen, TransformOptions::default())
        .ok()?;
    let mut cikti = vec![0; ornekler.len()];
    donusum.transform(&ornekler, &mut cikti).ok()?;
    Some(
        ornekler
            .iter()
            .zip(&cikti)
            .all(|(a, b)| a.abs_diff(*b) <= SRGB_ESIGI),
    )
}

fn dilimle<S: Copy + Default>(
    ornekler: &mut [S],
    kanal: usize,
    donusum: &(impl TransformExecutor<S> + ?Sized),
) -> Option<()> {
    let mut ara = vec![S::default(); DILIM_PIKSEL * kanal];
    for dilim in ornekler.chunks_mut(DILIM_PIKSEL * kanal) {
        let kaynak = ara.get_mut(..dilim.len())?;
        kaynak.copy_from_slice(dilim);
        donusum.transform(kaynak, dilim).ok()?;
    }
    Some(())
}
