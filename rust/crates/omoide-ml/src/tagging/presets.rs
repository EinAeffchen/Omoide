//! `app/tagging_presets.py`: model-specific starting cutoffs (object tags
//! only), measured on COCO; user overrides and feedback take precedence.
//! Generated from the Python file (values copied verbatim).

/// `CLIP_THRESHOLDS.get(signature, {})`.
pub fn clip_presets(signature: &str) -> &'static [(&'static str, f64)] {
    match signature {
        "xlm-roberta-base-ViT-B-32:views-v1:center:prompts-v2" => &[
            ("person", 0.1144589),
            ("bicycle", 0.1849589),
            ("car", 0.172308),
            ("bus", 0.2142805),
            ("bird", 0.1849589),
            ("cat", 0.1849589),
            ("dog", 0.1580083),
            ("horse", 0.1849589),
            ("bottle", 0.2128679),
            ("banana", 0.1849589),
            ("pizza", 0.2041188),
            ("chair", 0.1849589),
            ("potted plant", 0.160044),
            ("laptop", 0.1849589),
        ],
        "xlm-roberta-base-ViT-B-32:views-v1:full:prompts-v2" => &[
            ("person", 0.1278445),
            ("bicycle", 0.1894142),
            ("car", 0.1707328),
            ("bus", 0.1695484),
            ("bird", 0.1894142),
            ("cat", 0.1894142),
            ("dog", 0.1708336),
            ("horse", 0.1894142),
            ("bottle", 0.2029381),
            ("banana", 0.1894142),
            ("pizza", 0.1964976),
            ("chair", 0.1894142),
            ("potted plant", 0.1746512),
            ("laptop", 0.1894142),
        ],
        "xlm-roberta-base-ViT-B-32:views-v1:multi:prompts-v2" => &[
            ("person", 0.122782),
            ("bicycle", 0.1997616),
            ("car", 0.1857902),
            ("bus", 0.1822472),
            ("bird", 0.1997616),
            ("cat", 0.2162996),
            ("dog", 0.1891793),
            ("horse", 0.1997616),
            ("bottle", 0.2147463),
            ("banana", 0.1997616),
            ("pizza", 0.2053474),
            ("chair", 0.1997616),
            ("potted plant", 0.1997616),
            ("laptop", 0.1997616),
        ],
        _ => &[],
    }
}

/// `RAM_THRESHOLDS.get(signature, {})`.
pub fn ram_presets(signature: &str) -> &'static [(&'static str, f64)] {
    match signature {
        "ram++:vision_model_fp16.onnx:428548973" => &[
            ("person", 0.72265625),
            ("bicycle", 0.8999999761581421),
            ("car", 0.875),
            ("bus", 0.886474609375),
            ("bird", 0.8299999833106995),
            ("cat", 0.88720703125),
            ("dog", 0.8999999761581421),
            ("horse", 0.8700000047683716),
            ("bottle", 0.860595703125),
            ("banana", 0.8299999833106995),
            ("pizza", 0.77978515625),
            ("chair", 0.7699999809265137),
            ("laptop", 0.7900000214576721),
        ],
        _ => &[],
    }
}
