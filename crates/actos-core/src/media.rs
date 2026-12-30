//! Yüklenen görsellerin doğrulanması ve normalize edilmesi.
//!
//! Bu modül **ağ ve veritabanı bilmiyor**: girdisi ham baytlar, çıktısı
//! işlenmiş baytlar. Depolamaya yükleme ve `attachments` satırını yazma
//! [`crate::attachment`]'ın işi.
//!
//! ## Doğrulama sırası ve neden bu sırada
//!
//! 1. **Boyut** — en ucuz kontrol, en başta. Kod çözücüye hiç girmeden
//!    reddediyoruz.
//! 2. **Magic byte** ([`infer`]) — dosyanın gerçek biçimi. Uzantıya ve
//!    `Content-Type` header'ına **asla** güvenilmiyor: ikisi de istemcinin
//!    yazdığı metin. `.jpg` uzantılı bir HTML dosyası ya da `image/png`
//!    diyen bir ZIP burada durur.
//! 3. **Allowlist** — yalnızca [`ALLOWED_MIME_TYPES`]. Denylist değil:
//!    "şunlar yasak" listesi her yeni biçimde eksik kalır.
//! 4. **Boyut sınırı (piksel)** — kod çözmeden ÖNCE, yalnızca başlıktan
//!    okunan genişlik/yükseklik ile. Sıkıştırma bombası koruması bu:
//!    50 KB'lık bir PNG, 50 000 × 50 000 piksel (≈10 GB ham veri) olduğunu
//!    iddia edebilir. Baytların küçük olması kod çözüldüğünde de küçük
//!    olacağı anlamına gelmiyor.
//! 5. **Kod çözme** — `image::Limits` ile ayrıca ayrılabilecek bellek de
//!    sınırlı; başlıktaki boyutlar yalan söylüyorsa ikinci savunma hattı.
//!
//! ## EXIF yönelimi
//!
//! Telefonlar pikselleri çoğunlukla sensörün yatay düzeninde kaydedip dönüşü
//! EXIF `Orientation` etiketine yazıyor. Çıktıda metadata kalmadığı için
//! etiket küçültmeden ÖNCE piksellere uygulanmak zorunda; `width`, `height` ve
//! küçük resim dönmüş görselden geliyor. İstemciler telafi etmiyor, tek
//! doğru kaynak burası. Etiket yoksa ya da okunamıyorsa görsel olduğu gibi
//! kalıyor — yönelim hiçbir yüklemeyi reddettirmiyor. Daha önce saklanmış
//! görseller düzeltilemez: etiket atılmıştı.
//!
//! 90°'lik dönüşler ikinci bir piksel tamponu istiyor, yani en kötü durumda
//! kod çözme tavanının iki katı (~512 MiB) kısa süreliğine ayrılıyor.
//!
//! PNG'de standart `eXIf` parçası `IDAT` öncesinde de sonrasında (trailing) da
//! okunuyor (`png_yonelimi`, sıfır ayırma, boyu dosya ile sınırlı). Eski PNG
//! metin parçalarında (`tEXt`/`zTXt`/`iTXt`, ör. ImageMagick `Raw profile type
//! exif`) saklanan EXIF **bilinçli olarak desteklenmiyor**: modern araçlar
//! standart `eXIf` parçasını kullanıyor; `zTXt` açmak kendi sıkıştırma
//! bombası yüzeyini getiriyor ve hex-kodlu özel profiller nadir eski dosyalar
//! için bellek bütçesi ve ayrıştırıcı karmaşıklığına değmiyor. Bu parçalar
//! sessizce atlanır ve hiçbir yüklemeyi reddettirmez.
//!
//! ## Renk yönetimi
//!
//! Çıktı her zaman sRGB ve profilsiz. Kaynakta sRGB'den farklı bir ICC profili
//! (ör. Display P3, Adobe RGB) varsa pikseller kod çözmeden hemen sonra
//! dönüştürülüyor (`color` alt modülü). Profilsiz, sRGB profilli ya da bozuk
//! profilli görsellerin pikselleri değişmiyor. Yalnızca ICC okunuyor: PNG'nin
//! `cICP`/`gAMA`/`cHRM` parçaları ve CMYK profilleri uygulanmıyor. Daha önce
//! saklanmış görseller düzeltilemez: profil atılmıştı.
//!
//! ## Çıktı kodlaması
//!
//! Çıktı her zaman WebP, ama kaynağa göre iki kipte:
//!
//! - **Kayıplı** (libwebp, kalite [`WEBP_QUALITY`]): JPEG ve kaynağı kayıplı
//!   olan WebP. Bunlar fotoğraf; kayıpsız saklamak zaten atılmış ayrıntıyı ve
//!   JPEG gürültüsünü ~10 kat büyük dosyayla koruyordu. Saydamlık kayıpsız
//!   kalıyor.
//! - **Kayıpsız**: PNG, GIF, kayıpsız WebP. Ekran görüntüsü ve çizimlerde
//!   kayıpsız hem keskin hem daha küçük. WebP'nin türü bit akışından
//!   okunuyor; anlaşılamazsa kayıpsız sayılıyor.
//!
//! Daha önce saklanmış görseller yeniden kodlanmıyor.
//!
//! ## Bellek ve eşzamanlılık
//!
//! [`process_image`] CPU'da koşan, senkron bir işlev; async koddan
//! [`process_image_async`] çağrılmalı. O da aynı anda en fazla
//! [`MAX_CONCURRENT_PROCESSING`] görsel işliyor: izinli en büyük görsel tek
//! başına ~0,5 GiB tepe bellek istiyor ve üretim sunucusunda kullanılabilir
//! bellek ~1,3 GB (`docs/DEPLOYMENT.md` §7), yani ikincisi sığmıyor.
//!
//! ## EXIF neden ayrıca silinmiyor
//!
//! Silmeye gerek yok: görsel ham piksellere kod çözülüp **sıfırdan** WebP
//! olarak yeniden kodlanıyor. EXIF, XMP, ICC ve gömülü küçük resimler dahil
//! bütün metadata bu adımda düşüyor — çünkü çıktı kaynak dosyanın hiçbir
//! baytını taşımıyor. Konum bilgisi taşıyan bir fotoğrafın koordinatları
//! böylece asla depolamaya ulaşmıyor.

mod color;

use std::borrow::Cow;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, ImageResult, Limits,
    imageops::FilterType, metadata::Orientation,
};
use tokio::sync::Semaphore;

use crate::error::{Error, Result};

/// Kabul edilen MIME tipleri. Uzantı değil, magic byte'tan tespit edilen
/// gerçek biçim bunlarla karşılaştırılıyor.
pub const ALLOWED_MIME_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/webp", "image/gif"];

/// Normalize edilmiş görselin azami kenar uzunluğu. Daha büyükler oranı
/// korunarak küçültülüyor.
pub const MAX_DIMENSION: u32 = 2048;

/// Küçük önizleme görselinin azami kenar uzunluğu.
pub const THUMBNAIL_DIMENSION: u32 = 320;

/// Kod çözmeden önce kabul edilen azami piksel sayısı (genişlik × yükseklik).
///
/// 50 megapiksel: 8K bir fotoğraf (~33 MP) geçer, sıkıştırma bombası geçmez.
/// Ham RGBA olarak yaklaşık 200 MB'a karşılık geliyor — [`decode_limits`]
/// ayrıca bellek tavanı koyuyor.
pub const MAX_PIXELS: u64 = 50_000_000;

/// Kayıplı WebP kalitesi (0–100).
pub const WEBP_QUALITY: f32 = 85.0;

/// Süreç genelinde aynı anda işlenen azami görsel sayısı; gerekçesi modül
/// dokümanındaki "Bellek ve eşzamanlılık" bölümünde.
pub const MAX_CONCURRENT_PROCESSING: usize = 1;

static PROCESSING_SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_PROCESSING);

/// İşlenmiş görsel: normalize edilmiş asıl dosya + küçük önizleme.
#[derive(Debug, Clone)]
pub struct ProcessedImage {
    /// WebP baytları.
    pub data: Vec<u8>,
    /// WebP baytları, [`THUMBNAIL_DIMENSION`] sınırında.
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl ProcessedImage {
    /// Çıktının MIME tipi — normalize sonrası her zaman WebP.
    #[must_use]
    pub const fn mime_type() -> &'static str {
        "image/webp"
    }
}

/// Kod çözücüye uygulanan bellek/boyut tavanları.
///
/// [`MAX_PIXELS`] kontrolü başlıktaki *iddia edilen* boyutu denetliyor;
/// bu limitler ise kod çözücünün gerçekten ayırabileceği belleği
/// sınırlıyor. İkisi ayrı savunma: bozuk ya da kötü niyetli bir başlık
/// birinciyi atlatsa bile ikincisi çalışıyor.
fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION * 8);
    limits.max_image_height = Some(MAX_DIMENSION * 8);
    // 256 MiB: MAX_PIXELS'in ham RGBA karşılığının biraz üstünde.
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

/// Ham baytları doğrulayıp normalize edilmiş WebP'ye çevirir.
///
/// `max_bytes` çağırandan geliyor (yapılandırmadan okunan yükleme sınırı) —
/// bu modül yapılandırma bilmiyor.
///
/// # Errors
/// Dosya boşsa, `max_bytes`'ı aşıyorsa, biçimi tanınmıyorsa, allowlist'te
/// değilse, [`MAX_PIXELS`]'i aşıyorsa ya da kod çözülemiyorsa
/// [`Error::UnsupportedMedia`] veya [`Error::Validation`].
pub fn process_image(bytes: &[u8], max_bytes: usize) -> Result<ProcessedImage> {
    let (image, lossy) = decode_upload(bytes, max_bytes)?;
    let normalized = kucult(&image, MAX_DIMENSION);
    let thumbnail = kucult(&normalized, THUMBNAIL_DIMENSION);

    Ok(ProcessedImage {
        data: webp_kodla(&normalized, lossy)?,
        thumbnail: webp_kodla(&thumbnail, lossy)?,
        width: normalized.width(),
        height: normalized.height(),
    })
}

fn decode_upload(bytes: &[u8], max_bytes: usize) -> Result<(DynamicImage, bool)> {
    if bytes.is_empty() {
        return Err(Error::Validation("file is empty".to_owned()));
    }
    if bytes.len() > max_bytes {
        return Err(Error::Validation(format!(
            "file too large: {} bytes, limit {max_bytes} bytes",
            bytes.len()
        )));
    }

    let mime = detect_mime(bytes)?;

    // İki ayrı okuyucu kuruluyor: `ImageReader` `Clone` değil ve
    // `into_dimensions` okuyucuyu tüketiyor. Baytlar zaten bellekte olduğu
    // için ikinci okuyucuyu kurmanın maliyeti yok.
    let boyut_okuyucu = yeni_okuyucu(bytes)?;

    // Kod çözmeden ÖNCE boyut kontrolü: sıkıştırma bombası koruması burada.
    // `into_dimensions` yalnızca başlığı okuyor, piksel verisine hiç
    // dokunmuyor.
    let (genislik, yukseklik) = boyut_okuyucu
        .into_dimensions()
        .map_err(|_| Error::UnsupportedMedia("could not read image dimensions".to_owned()))?;

    let piksel = u64::from(genislik) * u64::from(yukseklik);
    if piksel > MAX_PIXELS {
        return Err(Error::Validation(format!(
            "image too large: {genislik}x{yukseklik} = {piksel} pixels, limit {MAX_PIXELS}"
        )));
    }

    let mut kod_okuyucu = yeni_okuyucu(bytes)?;
    kod_okuyucu.limits(decode_limits());

    let gorsel = kod_coz(kod_okuyucu, bytes, mime)
        .map_err(|_| Error::UnsupportedMedia(format!("could not decode {mime} file")))?;

    let kayipli = match mime {
        "image/jpeg" => true,
        "image/webp" => webp_kayipli(bytes),
        _ => false,
    };

    Ok((gorsel, kayipli))
}

pub(crate) async fn process_community_image(
    bytes: &[u8],
    max_bytes: usize,
    aspect_width: u32,
    max_height: u32,
) -> Result<Vec<u8>> {
    run_bounded(&PROCESSING_SLOTS, || {
        let bytes = bytes.to_vec();
        move || {
            let (image, lossy) = decode_upload(&bytes, max_bytes)?;
            // Crop after orientation. Avoid enlarging images except for inputs
            // too narrow to produce even one row at the requested aspect ratio.
            let height = (image.width() / aspect_width)
                .min(image.height())
                .clamp(1, max_height);
            let cropped = image.resize_to_fill(height * aspect_width, height, FilterType::Lanczos3);
            webp_kodla(&cropped, lossy)
        }
    })
    .await?
}

/// [`process_image`]'ı async iş parçacıklarının dışında, sınırlı sayıda
/// eşzamanlılıkla çalıştırır. Sıra dolu ise bekler.
///
/// # Errors
/// [`process_image`] ile aynı; iş parçacığı çökerse [`Error::Internal`].
pub async fn process_image_async(bytes: &[u8], max_bytes: usize) -> Result<ProcessedImage> {
    // Baytlar izin alındıktan SONRA kopyalanıyor: sırada bekleyenler ikinci
    // bir kopya tutmuyor.
    run_bounded(&PROCESSING_SLOTS, || {
        let bytes = bytes.to_vec();
        move || process_image(&bytes, max_bytes)
    })
    .await?
}

/// `slots`'tan izin alıp işi engelleyici iş parçacığı havuzunda koşturur.
///
/// İzin işin **içine** taşınıyor: istek zaman aşımıyla iptal edilse bile
/// `spawn_blocking` işi durmuyor, belleğini tutmaya devam ediyor; izin de
/// onunla birlikte kalmak zorunda.
async fn run_bounded<T, F>(slots: &'static Semaphore, prepare: impl FnOnce() -> F) -> Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let izin = slots
        .acquire()
        .await
        .map_err(|_| Error::Internal("image processing is unavailable".to_owned()))?;
    let is = prepare();
    tokio::task::spawn_blocking(move || {
        let _izin = izin;
        is()
    })
    .await
    .map_err(|e| Error::Internal(format!("image processing task failed: {e}")))
}

/// Daha önce saklanmış bir görselin yeniden kodlanmış hâli.
#[derive(Debug, Clone)]
pub struct Reencoded {
    pub image: ProcessedImage,
    /// Kaynak bayt akışı zaten kayıplı mıydı?
    pub source_lossy: bool,
}

/// Bucket'taki WebP'yi yeniden kodlar; isteğe bağlı olarak önce döndürür.
///
/// Yüklenen özgün dosya (dolayısıyla türü ve EXIF yönü) saklanmadığı için
/// hangi kipin uygun olduğuna çağıran karar veriyor (`crate::media_optimize`).
///
/// # Errors
/// Baytlar WebP değilse ya da çözülemezse [`Error::UnsupportedMedia`];
/// kodlama başarısız olursa [`Error::Internal`].
pub fn reencode_stored(bytes: &[u8], rotation: Orientation, lossy: bool) -> Result<Reencoded> {
    let mut okuyucu = ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::WebP);
    okuyucu.limits(decode_limits());
    let mut gorsel = okuyucu
        .decode()
        .map_err(|e| Error::UnsupportedMedia(format!("could not decode stored image: {e}")))?;
    gorsel.apply_orientation(rotation);

    let onizleme = kucult(&gorsel, THUMBNAIL_DIMENSION);
    Ok(Reencoded {
        image: ProcessedImage {
            width: gorsel.width(),
            height: gorsel.height(),
            data: webp_kodla(&gorsel, lossy)?,
            thumbnail: webp_kodla(&onizleme, lossy)?,
        },
        source_lossy: webp_kayipli(bytes),
    })
}

/// Görseli [`decode_limits`] altında çözer ve EXIF yönelimini uygular.
///
/// `ImageReader::decode` yönelimi okumaya izin vermiyor, bu yüzden onun
/// yaptıkları burada tekrarlanıyor. Dikkat: `into_decoder` çıktı tamponunu
/// `max_alloc`'tan **düşmüyor**; `reserve` satırı silinirse bellek tavanı
/// sessizce kaybolur.
fn kod_coz(
    okuyucu: ImageReader<std::io::Cursor<&[u8]>>,
    bytes: &[u8],
    mime: &str,
) -> ImageResult<DynamicImage> {
    let mut cozucu = okuyucu.into_decoder()?;

    let mut limits = decode_limits();
    limits.reserve(cozucu.total_bytes())?;
    cozucu.set_limits(limits)?;

    // WebP çözücüsünün `orientation()`'ı kullanılmıyor: `EXIF` parçasını
    // başlığın iddia ettiği boyda (4 GB'a kadar) ayırıyor.
    // PNG çözücüsü de `IDAT` sonrasındaki `eXIf` parçasını görmüyor; bu
    // yüzden `png_yonelimi` bütün parçaları kopyalamadan tarıyor.
    let yonelim = match mime {
        "image/webp" => webp_yonelimi(bytes),
        "image/png" => png_yonelimi(bytes),
        _ => cozucu.orientation().ok(),
    };

    let profil = color::gomulu_profil(bytes, mime, &mut cozucu);
    let mut gorsel = DynamicImage::from_decoder(cozucu)?;
    if let Some(profil) = profil {
        color::srgbye_cevir(&mut gorsel, &profil);
    }
    gorsel.apply_orientation(yonelim.unwrap_or(Orientation::NoTransforms));
    Ok(gorsel)
}

/// PNG'nin standart `eXIf` parçasını `IDAT` öncesi veya sonrasında (trailing)
/// kopyalamadan bulup yönelimi okur.
///
/// Eski metin parçalarındaki (`tEXt`/`zTXt`/`iTXt`) EXIF profilleri bilinçli
/// olarak okunmaz (gerekçe modül dokümanındaki "EXIF yönelimi" bölümünde).
/// Dosyaya sığmayan bir boy iddiası ya da bozuk parça hiçbir zaman yüklemeyi
/// reddetmez; yalnızca `None` döner.
fn png_yonelimi(bytes: &[u8]) -> Option<Orientation> {
    png_parcalari(bytes)?
        .filter(|(ad, _)| ad == b"eXIf")
        .find_map(|(_, veri)| {
            let tiff = veri.strip_prefix(b"Exif\0\0").unwrap_or(veri);
            Orientation::from_exif_chunk(tiff)
        })
}

/// PNG parçalarını kopyalamadan gezer: (ad, veri). `IEND`'de ya da dosyaya
/// sığmayan ilk parçada durur. PNG imzası yoksa `None`.
fn png_parcalari(bytes: &[u8]) -> Option<impl Iterator<Item = ([u8; 4], &[u8])>> {
    const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let mut kalan = bytes.strip_prefix(PNG_SIGNATURE)?;
    Some(std::iter::from_fn(move || {
        let (baslik, rest) = kalan.split_first_chunk::<8>()?;
        let [l0, l1, l2, l3, a, b, c, d] = *baslik;
        let boy = usize::try_from(u32::from_be_bytes([l0, l1, l2, l3])).ok()?;
        let veri = rest.get(..boy)?;
        let ad = [a, b, c, d];
        // 4 baytlık CRC parçasını atla.
        kalan = boy
            .checked_add(4)
            .filter(|_| &ad != b"IEND")
            .and_then(|adim| rest.get(adim..))
            .unwrap_or_default();
        Some((ad, veri))
    }))
}

/// WebP'nin `EXIF` parçasından yönelimi okur.
fn webp_yonelimi(bytes: &[u8]) -> Option<Orientation> {
    let exif = webp_parcasi(bytes, *b"EXIF")?;
    // Bazı yazıcılar JPEG'deki APP1 önekini de kopyalıyor.
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    Orientation::from_exif_chunk(tiff)
}

/// WebP'nin adı verilen metadata parçasını kopyalamadan bulur.
///
/// Metadata yalnızca genişletilmiş (`VP8X`) biçimde geçerli; dosyaya sığmayan
/// bir boy iddiası "parça yok" sayılıyor.
fn webp_parcasi(bytes: &[u8], aranan: [u8; 4]) -> Option<&[u8]> {
    // 12 bayt: `RIFF`, toplam boy, `WEBP`.
    let govde = bytes.get(12..)?;
    if !govde.starts_with(b"VP8X") {
        return None;
    }
    let (_, boy, veri) = riff_parcalari(govde).find(|(ad, ..)| *ad == aranan)?;
    veri.get(..boy)
}

/// WebP'nin görüntü verisi kayıplı (`VP8 `) mı? Kayıpsız (`VP8L`) ya da
/// anlaşılamayan her şey `false`.
///
/// Animasyonlularda görüntü parçası `ANMF` içinde; yalnızca ilk kare
/// saklandığı için ona bakılıyor.
fn webp_kayipli(bytes: &[u8]) -> bool {
    fn tur(parcalar: &[u8]) -> Option<bool> {
        riff_parcalari(parcalar).find_map(|(ad, ..)| match &ad {
            b"VP8 " => Some(true),
            b"VP8L" => Some(false),
            _ => None,
        })
    }

    let (Some(b"RIFF"), Some(b"WEBP"), Some(govde)) =
        (bytes.get(..4), bytes.get(8..12), bytes.get(12..))
    else {
        return false;
    };
    for (ad, boy, veri) in riff_parcalari(govde) {
        match &ad {
            b"VP8 " => return true,
            b"VP8L" => return false,
            // 16 bayt: karenin konumu, boyutu, süresi ve bayrakları.
            b"ANMF" => return veri.get(16..boy).and_then(tur).unwrap_or(false),
            _ => {}
        }
    }
    false
}

/// RIFF parçalarını kopyalamadan gezer: (ad, başlığın iddia ettiği boy,
/// başlıktan sonraki bütün baytlar). Boy dosyayı aşabilir; veriyi alan
/// `get(..boy)` ile denetlemeli.
fn riff_parcalari(mut kalan: &[u8]) -> impl Iterator<Item = ([u8; 4], usize, &[u8])> {
    std::iter::from_fn(move || {
        let (baslik, veri) = kalan.split_first_chunk::<8>()?;
        let [a, b, c, d, boy @ ..] = *baslik;
        let boy = usize::try_from(u32::from_le_bytes(boy)).ok()?;
        // RIFF parçaları çift bayta hizalı.
        kalan = boy
            .checked_add(boy & 1)
            .and_then(|adim| veri.get(adim..))
            .unwrap_or_default();
        Some(([a, b, c, d], boy, veri))
    })
}

/// Bayt dilimi üzerinde biçimi tahmin edilmiş bir okuyucu kurar.
///
/// # Errors
/// Biçim tahmin edilemezse [`Error::UnsupportedMedia`].
fn yeni_okuyucu(bytes: &[u8]) -> Result<ImageReader<std::io::Cursor<&[u8]>>> {
    ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Error::UnsupportedMedia("could not read file format".to_owned()))
}

/// Magic byte'lardan gerçek MIME tipini tespit eder ve allowlist'e bakar.
///
/// # Errors
/// Biçim tanınmıyorsa ya da allowlist'te değilse
/// [`Error::UnsupportedMedia`].
fn detect_mime(bytes: &[u8]) -> Result<&'static str> {
    let Some(kind) = infer::get(bytes) else {
        return Err(Error::UnsupportedMedia(
            "file format not recognized (no magic byte match)".to_owned(),
        ));
    };

    ALLOWED_MIME_TYPES
        .iter()
        .find(|izinli| **izinli == kind.mime_type())
        .copied()
        .ok_or_else(|| {
            Error::UnsupportedMedia(format!(
                "unsupported format: {} (allowed: {})",
                kind.mime_type(),
                ALLOWED_MIME_TYPES.join(", ")
            ))
        })
}

/// Görseli oranı koruyarak `azami` kenar uzunluğuna küçültür.
///
/// Zaten küçükse **büyütmüyor**: yükleneni olduğundan büyük göstermek hem
/// kaliteyi düşürür hem dosyayı şişirir.
fn kucult(gorsel: &DynamicImage, azami: u32) -> DynamicImage {
    if gorsel.width() <= azami && gorsel.height() <= azami {
        return gorsel.clone();
    }
    // `Lanczos3`: küçültmede en iyi kaliteyi veren filtre. Yükleme yolu
    // zaten hız değil doğruluk odaklı (dosya başına bir kez çalışıyor).
    gorsel.resize(azami, azami, FilterType::Lanczos3)
}

/// Görseli WebP olarak kodlar.
///
/// # Errors
/// Kodlama başarısız olursa [`Error::Internal`] — bu bir sunucu hatası,
/// istemcinin girdisiyle ilgili değil: girdi zaten başarıyla çözülmüştü.
fn webp_kodla(gorsel: &DynamicImage, kayipli: bool) -> Result<Vec<u8>> {
    if kayipli {
        return webp_kayipli_kodla(gorsel);
    }
    let mut cikti = std::io::Cursor::new(Vec::new());
    gorsel
        .write_to(&mut cikti, ImageFormat::WebP)
        .map_err(|e| Error::Internal(format!("webp encoding failed: {e}")))?;
    Ok(cikti.into_inner())
}

/// libwebp ile [`WEBP_QUALITY`] kalitesinde kayıplı kodlama.
///
/// `webp::Encoder::encode` kullanılmıyor: hatada panikliyor.
///
/// # Errors
/// libwebp başarısız olursa [`Error::Internal`].
fn webp_kayipli_kodla(gorsel: &DynamicImage) -> Result<Vec<u8>> {
    let (en, boy) = (gorsel.width(), gorsel.height());
    // libwebp yalnızca 8 bitlik RGB ve RGBA alıyor (gri JPEG de gelebiliyor).
    let (pikseller, duzen): (Cow<'_, [u8]>, _) = match gorsel {
        DynamicImage::ImageRgb8(g) => (Cow::Borrowed(g), webp::PixelLayout::Rgb),
        DynamicImage::ImageRgba8(g) => (Cow::Borrowed(g), webp::PixelLayout::Rgba),
        g if g.color().has_alpha() => (g.to_rgba8().into_raw().into(), webp::PixelLayout::Rgba),
        g => (g.to_rgb8().into_raw().into(), webp::PixelLayout::Rgb),
    };

    webp::Encoder::new(&pikseller, duzen, en, boy)
        .encode_simple(false, WEBP_QUALITY)
        .map(|bellek| bellek.to_vec())
        .map_err(|e| Error::Internal(format!("webp encoding failed: {e:?}")))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::Duration;

    use super::*;

    fn riff(parcalar: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WEBP".to_vec();
        for (ad, veri) in parcalar {
            v.extend_from_slice(*ad);
            v.extend(u32::try_from(veri.len()).expect("sığmalı").to_le_bytes());
            v.extend_from_slice(veri);
            v.resize(v.len() + veri.len() % 2, 0);
        }
        v
    }

    fn anmf(ad: &[u8; 4]) -> Vec<u8> {
        let mut v = vec![0; 16];
        v.extend_from_slice(ad);
        v.extend(0u32.to_le_bytes());
        v
    }

    #[test]
    fn webp_turu_bit_akisindan_okunuyor() {
        assert!(webp_kayipli(&riff(&[(b"VP8 ", b"x")])));
        assert!(!webp_kayipli(&riff(&[(b"VP8L", b"x")])));
        let x = [0; 10];
        assert!(webp_kayipli(&riff(&[
            (b"VP8X", &x),
            (b"ICCP", b"tek"),
            (b"ALPH", b"a"),
            (b"VP8 ", b"x"),
        ])));
        assert!(!webp_kayipli(&riff(&[(b"VP8X", &x), (b"VP8L", b"x")])));
        assert!(webp_kayipli(&riff(&[
            (b"VP8X", &x),
            (b"ANMF", &anmf(b"VP8 "))
        ])));
        assert!(!webp_kayipli(&riff(&[
            (b"VP8X", &x),
            (b"ANMF", &anmf(b"VP8L"))
        ])));
    }

    #[test]
    fn anlasilamayan_webp_kayipsiz_sayiliyor() {
        let saglam = riff(&[(b"VP8X", &[0; 10]), (b"VP8 ", b"x")]);
        for uzunluk in 0..saglam.len() - 2 {
            assert!(!webp_kayipli(&saglam[..uzunluk]), "{uzunluk}");
        }
        assert!(!webp_kayipli(&riff(&[(b"ANMF", b"kisa")])));
        assert!(!webp_kayipli(b"RIFF\0\0\0\0WAVEVP8 \0\0\0\0"));
        // Dosyayı aşan boy iddiası: sonrası okunmuyor, panik de yok.
        let mut yalan = riff(&[(b"JUNK", b""), (b"VP8 ", b"x")]);
        yalan[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!webp_kayipli(&yalan));
    }

    #[tokio::test]
    async fn eszamanlilik_siniri_asilmiyor() {
        static SLOTS: Semaphore = Semaphore::const_new(2);
        let kosan = Arc::new(AtomicUsize::new(0));
        let en_cok = Arc::new(AtomicUsize::new(0));
        let isler: Vec<_> = (0..6)
            .map(|_| {
                let (kosan, en_cok) = (kosan.clone(), en_cok.clone());
                tokio::spawn(run_bounded(&SLOTS, || {
                    move || {
                        en_cok
                            .fetch_max(kosan.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(30));
                        kosan.fetch_sub(1, Ordering::SeqCst);
                    }
                }))
            })
            .collect();
        for is in isler {
            is.await.expect("görev").expect("iş");
        }
        assert_eq!(en_cok.load(Ordering::SeqCst), 2);
    }

    /// Tek iş parçacıklı runtime: iş runtime üstünde koşsaydı kanalı
    /// besleyecek kod hiç çalışamaz, `recv_timeout` dolardı.
    #[tokio::test]
    async fn is_async_is_parcacigini_tikamiyor() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let (gonder, al) = mpsc::channel();
        let is = tokio::spawn(run_bounded(&SLOTS, || {
            move || al.recv_timeout(Duration::from_secs(5)).is_ok()
        }));
        tokio::task::yield_now().await;
        gonder.send(()).expect("alıcı yaşıyor");
        assert!(is.await.expect("görev").expect("iş"));
    }

    #[tokio::test]
    async fn iptal_edilen_istek_izni_is_bitene_kadar_tutuyor() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let (basladi_gonder, basladi) = tokio::sync::oneshot::channel();
        let (bitir, bekle) = mpsc::channel::<()>();
        let istek = tokio::spawn(run_bounded(&SLOTS, || {
            move || {
                let _ = basladi_gonder.send(());
                let _ = bekle.recv_timeout(Duration::from_secs(5));
            }
        }));
        basladi.await.expect("iş başlamalı");
        istek.abort();
        assert!(istek.await.expect_err("iptal").is_cancelled());
        assert_eq!(SLOTS.available_permits(), 0, "iş hâlâ koşuyor");

        bitir.send(()).expect("alıcı yaşıyor");
        let _izin = tokio::time::timeout(Duration::from_secs(5), SLOTS.acquire())
            .await
            .expect("iş bitince izin dönmeli");
    }

    #[tokio::test]
    async fn gorsel_isleme_ortak_siradan_geciyor() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(4, 4)
            .write_to(&mut png, ImageFormat::Png)
            .expect("kodlanmalı");

        let izin = PROCESSING_SLOTS.acquire().await.expect("izin");
        let is = tokio::spawn(async move { process_image_async(png.get_ref(), 1024).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!is.is_finished(), "izin beklemeli");
        drop(izin);
        assert_eq!(is.await.expect("görev").expect("görsel").width, 4);
    }
}
