//! The text encodings that MCDR talks to the server with: what python does with `str.encode()` and `bytes.decode()`,
//! and `locale.getpreferredencoding()`.
//!
//! An encoding is given by its python codec name, like `utf8`, `gbk` or `cp936`

use encoding_rs::Encoding;

/// The encoding that the system prefers for text. Port of `locale.getpreferredencoding()`
pub fn get_preferred_encoding() -> String {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetACP() -> u32;
        }
        // SAFETY: it takes no argument, and it never fails
        format!("cp{}", unsafe { GetACP() })
    }
    #[cfg(not(windows))]
    {
        // the codeset of the locale, like the UTF-8 in en_US.UTF-8
        ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty())
            .and_then(|value| value.split_once('.').map(|(_, codeset)| codeset.split('@').next().unwrap_or(codeset).to_string()))
            .filter(|codeset| !codeset.is_empty())
            .unwrap_or_else(|| "UTF-8".to_string())
    }
}

enum Codec {
    Utf8,
    Ascii,
    Latin1,
    Other(&'static Encoding),
}

fn lookup(encoding: &str) -> Result<Codec, String> {
    let name = encoding.trim().to_lowercase().replace(['-', ' '], "_");
    Ok(match name.as_str() {
        "utf8" | "utf_8" | "u8" | "utf" | "cp65001" => Codec::Utf8,
        "ascii" | "us_ascii" | "646" => Codec::Ascii,
        "latin_1" | "latin1" | "iso_8859_1" | "iso8859_1" | "8859" | "cp819" | "latin" | "l1" => Codec::Latin1,
        "gbk" | "cp936" | "936" | "ms936" => Codec::Other(encoding_rs::GBK),
        "cp932" | "932" | "ms932" | "mskanji" | "ms_kanji" => Codec::Other(encoding_rs::SHIFT_JIS),
        "cp949" | "949" | "ms949" | "uhc" => Codec::Other(encoding_rs::EUC_KR),
        "cp950" | "950" | "ms950" => Codec::Other(encoding_rs::BIG5),
        _ => {
            // what python names with underscores, the web names with hyphens, or with nothing
            let mut labels = vec![name.replace('_', "-"), name.replace('_', "")];
            if let Some(code_page) = name.strip_prefix("cp").filter(|code_page| code_page.bytes().all(|c| c.is_ascii_digit())) {
                labels.push(format!("windows-{code_page}"));
                labels.push(format!("ibm{code_page}"));
            }
            let found = labels.iter().find_map(|label| Encoding::for_label(label.as_bytes()));
            Codec::Other(found.ok_or_else(|| format!("unknown encoding: {encoding}"))?)
        }
    })
}

/// If the encoding is one that MCDR knows
pub fn is_known_encoding(encoding: &str) -> bool {
    lookup(encoding).is_ok()
}

/// Port of `text.encode(encoding)`. It is an error if the encoding is unknown, or if there is a character that the encoding does not have
pub fn encode(text: &str, encoding: &str) -> Result<Vec<u8>, String> {
    let unencodable = || format!("'{encoding}' codec can't encode the text");
    match lookup(encoding)? {
        Codec::Utf8 => Ok(text.as_bytes().to_vec()),
        Codec::Ascii => text.is_ascii().then(|| text.as_bytes().to_vec()).ok_or_else(unencodable),
        Codec::Latin1 => text.chars().map(|c| u8::try_from(u32::from(c)).map_err(|_| unencodable())).collect(),
        Codec::Other(codec) => {
            if codec.output_encoding() != codec {
                // ponytail: encoding_rs does not encode to utf-16. Add an encoder for it when someone runs such a server
                return Err(format!("encoding text with '{encoding}' is not supported"));
            }
            let (data, _, has_unmappable) = codec.encode(text);
            if has_unmappable {
                return Err(unencodable());
            }
            Ok(data.into_owned())
        }
    }
}

/// Port of `data.decode(encoding)`. It is an error if the encoding is unknown, or if the data is not valid in the encoding
pub fn decode(data: &[u8], encoding: &str) -> Result<String, String> {
    let undecodable = || format!("'{encoding}' codec can't decode the bytes");
    match lookup(encoding)? {
        Codec::Utf8 => {
            std::str::from_utf8(data).map(str::to_string).map_err(|e| format!("'{encoding}' codec can't decode the bytes: {e}"))
        }
        Codec::Ascii => data.is_ascii().then(|| data.iter().map(|&b| char::from(b)).collect()).ok_or_else(undecodable),
        Codec::Latin1 => Ok(data.iter().map(|&b| char::from(b)).collect()),
        Codec::Other(codec) => {
            codec.decode_without_bom_handling_and_without_replacement(data).map(|text| text.into_owned()).ok_or_else(undecodable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs() {
        for encoding in ["utf8", "UTF-8", "utf_8", "gbk", "cp936", "GB18030", "big5"] {
            let data = encode("你好 abc", encoding).unwrap();
            assert_eq!(decode(&data, encoding).unwrap(), "你好 abc", "{encoding}");
        }
        assert_eq!(encode("你好", "gbk").unwrap(), [0xc4, 0xe3, 0xba, 0xc3]);
        assert_eq!(encode("é", "latin-1").unwrap(), [0xe9]);
        assert_eq!(decode(&[0xe9, 0x80], "iso8859_1").unwrap(), "é\u{80}");
        assert_eq!(decode(&[0x80], "cp1252").unwrap(), "€");
        assert_eq!(decode(b"abc", "ascii").unwrap(), "abc");

        assert!(encode("你好", "ascii").is_err() && encode("你好", "latin1").is_err() && encode("😀", "gbk").is_err());
        assert!(decode(&[0xc4, 0xe3, 0xba], "utf8").is_err() && decode(&[0xe9], "ascii").is_err());
        assert_eq!(encode("a", "no_such_codec").unwrap_err(), "unknown encoding: no_such_codec");
        assert!(!is_known_encoding("no_such_codec"));
        assert!(is_known_encoding(&get_preferred_encoding()), "{}", get_preferred_encoding());
    }
}
