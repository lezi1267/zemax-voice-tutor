use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

static RE_NUM: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?").unwrap());
static RE_RAYFAN_FIELD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:视场号|Field\s*#?)\s*=?\s*(\d+)").unwrap());
static RE_MTF_FIELD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:视场|Field)\s*[:：]\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)").unwrap());
static RE_MAX_DIST: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:最大畸变|Maximum Distortion)\s*[:=]\s*(-?[\d.]+)\s*%").unwrap());
static RE_DIST_FL: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:畸变焦距|Distortion Focal Length)\s*[:=]\s*(-?[\d.]+)").unwrap());

pub static ANALYSIS_ALIASES: Lazy<HashMap<&'static str, &'static str>> = Lazy::new(|| {
    HashMap::from([
        ("点列图", "StandardSpot"),
        ("标准点列图", "StandardSpot"),
        ("点列", "StandardSpot"),
        ("点内图", "StandardSpot"),
        ("spot", "StandardSpot"),
        ("spotdiagram", "StandardSpot"),
        ("光扇图", "RayFan"),
        ("光线像差", "RayFan"),
        ("光线像差图", "RayFan"),
        ("rayfan", "RayFan"),
        ("赛德尔图", "SeidelDiagram"),
        ("赛德尔像差图", "SeidelDiagram"),
        ("赛德尔系数", "SeidelCoefficients"),
        ("mtf", "FftMtf"),
        ("mtf曲线", "FftMtf"),
        ("mtf曲线图", "FftMtf"),
        ("fftmtf", "FftMtf"),
        ("衍射mtf", "FftMtf"),
        ("调制传递函数", "FftMtf"),
        ("fft调制传递函数", "FftMtf"),
        ("离焦mtf", "FftThroughFocusMtf"),
        ("惠更斯mtf", "HuygensMtf"),
        ("huygensmtf", "HuygensMtf"),
        ("几何mtf", "GeometricMtf"),
        ("2d布局", "Draw2D"),
        ("2d布局图", "Draw2D"),
        ("二维布局", "Draw2D"),
        ("二维布局图", "Draw2D"),
        ("截面图", "Draw2D"),
        ("二维截面图", "Draw2D"),
        ("光路图", "Draw2D"),
        ("布局图", "Draw2D"),
        ("layout", "Draw2D"),
        ("3d布局", "Draw3D"),
        ("3d布局图", "Draw3D"),
        ("三维布局", "Draw3D"),
        ("三维布局图", "Draw3D"),
        ("3d模型", "Draw3D"),
        ("3dlayout", "Draw3D"),
        ("实体模型", "ShadedModel"),
        ("阴影模型", "ShadedModel"),
        ("轴向像差", "LongitudinalAberration"),
        ("轴向色差", "LongitudinalAberration"),
        ("纵向像差", "LongitudinalAberration"),
        ("纵向色差", "LongitudinalAberration"),
        ("倍率色差", "LateralColor"),
        ("垂轴色差", "LateralColor"),
        ("场曲畸变", "FieldCurvatureAndDistortion"),
        ("场曲和畸变", "FieldCurvatureAndDistortion"),
        ("场曲", "FieldCurvatureAndDistortion"),
        ("畸变", "FieldCurvatureAndDistortion"),
        ("网格畸变", "GridDistortion"),
        ("基点", "CardinalPoints"),
        ("焦距", "CardinalPoints"),
        ("波前", "WavefrontMap"),
        ("波前图", "WavefrontMap"),
        ("包围能量", "DiffractionEncircledEnergy"),
        ("衍射包围能量", "DiffractionEncircledEnergy"),
        ("几何包围能量", "GeometricEncircledEnergy"),
        ("点扩散", "FftPsf"),
        ("点扩散函数", "FftPsf"),
        ("psf", "FftPsf"),
        ("fftpsf", "FftPsf"),
        ("惠更斯psf", "HuygensPsf"),
        ("huygenspsf", "HuygensPsf"),
        ("焦点位移", "FocalShiftDiagram"),
        ("焦点漂移", "FocalShiftDiagram"),
        ("光程差", "OpticalPathFan"),
        ("光程差图", "OpticalPathFan"),
        ("opd", "OpticalPathFan"),
        ("opd图", "OpticalPathFan"),
        ("渐晕", "VignettingDiagramSettings"),
        ("相对照度", "RelativeIllumination"),
        ("照明", "RelativeIllumination"),
        ("玻璃图", "GlassMap"),
        ("足迹图", "FootprintSettings"),
        ("系统检查", "SystemCheck"),
        ("公差直方图", "ToleranceHistogram"),
        ("公差良率", "ToleranceYield"),
        ("良率", "QuickYield"),
        ("透过率", "Transmission"),
        ("光线追迹", "RayTrace"),
        ("光线路径", "PathAnalysis"),
        ("泽尼克", "ZernikeStandardCoefficients"),
        ("离焦点列", "ThroughFocusSpot"),
        ("离焦点列图", "ThroughFocusSpot"),
        ("全视场像差", "FullFieldAberration"),
        ("干涉图", "Interferogram"),
        ("rms弥散", "RMSFocus"),
        ("表面数据", "SurfaceDataSettings"),
        ("系统数据", "SystemData"),
    ])
});

pub fn resolve_analysis_name(name: &str, available: &[String]) -> (Option<String>, Vec<String>) {
    let s = name.trim().to_lowercase().replace(' ', "");
    if s.is_empty() {
        return (None, available.to_vec());
    }
    let lookup_alias = |key: &str| -> Option<String> {
        ANALYSIS_ALIASES
            .get(key)
            .filter(|&&alias| available.iter().any(|n| n == alias))
            .map(|&alias| alias.to_string())
    };
    if let Some(hit) = lookup_alias(&s) {
        return (Some(hit), Vec::new());
    }
    for suffix in ["曲线图", "曲线", "窗口", "分析图", "分析", "图"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            if !stripped.is_empty() {
                if let Some(hit) = lookup_alias(stripped) {
                    return (Some(hit), Vec::new());
                }
            }
        }
    }
    for n in available {
        if n.to_lowercase() == s {
            return (Some(n.clone()), Vec::new());
        }
    }
    let cands: Vec<String> = available
        .iter()
        .filter(|n| n.to_lowercase().contains(&s))
        .cloned()
        .collect();
    if cands.len() == 1 {
        return (Some(cands[0].clone()), Vec::new());
    }
    if cands.is_empty() {
        (None, available.to_vec())
    } else {
        (None, cands)
    }
}

pub fn parse_values(text: &str, labels: &[&str]) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for line in text.lines() {
        if !line.contains(':') && !line.contains('：') {
            continue;
        }
        for &label in labels {
            if line.contains(label) {
                let norm = line.replace('：', ":");
                let tail = norm.rsplit(':').next().unwrap_or("").trim();
                let first_tok = tail.split_whitespace().next().unwrap_or("");
                if let Ok(num) = first_tok.parse::<f64>() {
                    out.entry(label.to_string())
                        .and_modify(|prev: &mut f64| {
                            if num > *prev {
                                *prev = num;
                            }
                        })
                        .or_insert(num);
                }
            }
        }
    }
    out
}

pub fn parse_spot(text: &str) -> Map<String, Value> {
    let vals = parse_values(text, &["RMS光斑半径", "RMS Spot Radius", "RMS Radius"]);
    let rms = vals
        .get("RMS光斑半径")
        .or_else(|| vals.get("RMS Spot Radius"))
        .or_else(|| vals.get("RMS Radius"))
        .copied();
    let mut m = Map::new();
    m.insert(
        "RMS光斑半径_um".to_string(),
        rms.map(|v| json!(v)).unwrap_or(Value::Null),
    );
    m
}

pub fn parse_rayfan(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let mut key_head: Option<String> = None;

    for line in text.lines() {
        let s = line.trim();
        let has_header = (s.contains("Table series") || s.contains("视场号") || s.contains("Field"))
            && (s.contains("子午")
                || s.contains("弧矢")
                || s.contains("Tangential")
                || s.contains("Sagittal"));
        if has_header {
            let tag = if s.contains("弧矢") || s.contains("Sagittal") {
                "弧矢"
            } else if s.contains("子午") || s.contains("Tangential") {
                "子午"
            } else {
                "?"
            };
            let field_str = RE_RAYFAN_FIELD
                .captures(s)
                .and_then(|c| c.get(1))
                .map(|m| format!("视场{}", m.as_str()))
                .unwrap_or_else(|| "视场?".to_string());
            key_head = Some(format!("RayFan_{tag}_{field_str}"));
            continue;
        }
        let Some(ref head) = key_head else { continue };
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.len() == 2 {
            if let (Ok(py), Ok(ab)) = (parts[0].parse::<f64>(), parts[1].parse::<f64>()) {
                if (py.abs() - 1.0).abs() < 1e-6 {
                    let suffix = if py < 0.0 { "_下缘" } else { "_上缘" };
                    out.insert(format!("{head}{suffix}"), json!(ab));
                }
            }
        }
    }
    out
}

pub fn parse_cardinal(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if text.contains("基点计算错误") || text.contains("Cardinal point calculation error") {
        out.insert(
            "EFL_error".to_string(),
            json!("Zemax 报“基点计算错误”:当前系统没有光焦度,焦距是无穷大"),
        );
        return out;
    }
    for line in text.lines() {
        let s = line.trim_start_matches(['\u{feff}', ' ']);
        if s.starts_with("Focal Length") || s.starts_with("焦长") {
            let tail = line.split_once(':').map(|x| x.1).unwrap_or(line);
            let nums: Vec<f64> = RE_NUM
                .find_iter(tail)
                .filter_map(|m| m.as_str().parse::<f64>().ok())
                .collect();
            if nums.len() >= 2 {
                out.insert("EFL_mm".to_string(), json!(nums[1]));
                return out;
            }
            if let Some(&n0) = nums.first() {
                out.insert("EFL_mm".to_string(), json!(n0));
                return out;
            }
        }
    }
    out.insert(
        "EFL_error".to_string(),
        json!("Cardinal Points 输出里没找到焦距行,分析可能没跑成"),
    );
    out
}

pub fn parse_mtf(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if text.contains("取样太低") || text.contains("Sampling too low") {
        out.insert(
            "MTF警告".to_string(),
            json!("Zemax 提示取样太低、数据不准:让学生提高采样(或先别拿这个数下结论)"),
        );
    }

    let mut order: Vec<String> = Vec::new();
    let mut blocks: HashMap<String, Vec<(f64, f64, f64)>> = HashMap::new();
    let mut cur_key: Option<String> = None;

    for line in text.lines() {
        let s = line.trim();
        if let Some(caps) = RE_MTF_FIELD.captures(s) {
            let k = format!("{},{}", &caps[1], &caps[2]);
            if !blocks.contains_key(&k) {
                order.push(k.clone());
                blocks.insert(k.clone(), Vec::new());
            }
            cur_key = Some(k);
            continue;
        }
        let Some(ref k) = cur_key else { continue };
        let p: Vec<&str> = s.split_whitespace().collect();
        if p.len() == 3 {
            if let (Ok(f), Ok(t), Ok(sg)) = (
                p[0].parse::<f64>(),
                p[1].parse::<f64>(),
                p[2].parse::<f64>(),
            ) {
                if let Some(vec) = blocks.get_mut(k) {
                    vec.push((f, t, sg));
                }
            }
        }
    }

    if !blocks.values().any(|v| !v.is_empty()) {
        out.insert(
            "MTF说明".to_string(),
            json!("MTF 分析没给出数据行:先让学生对焦(Quick Focus)或提高采样,再跑一次"),
        );
        return out;
    }

    for k in order {
        let Some(rows) = blocks.get(&k) else { continue };
        if rows.is_empty() {
            continue;
        }
        for target in [30.0_f64, 50.0_f64] {
            if let Some(&(f, tan, sag)) = rows
                .iter()
                .min_by(|a, b| (a.0 - target).abs().total_cmp(&(b.0 - target).abs()))
            {
                let fi = f.round() as i64;
                out.insert(
                    format!("MTF@{fi}lp_mm_子午_视场{k}"),
                    json!((tan * 1000.0).round() / 1000.0),
                );
                out.insert(
                    format!("MTF@{fi}lp_mm_弧矢_视场{k}"),
                    json!((sag * 1000.0).round() / 1000.0),
                );
            }
        }
        if let Some(&(cut, _, _)) = rows.iter().find(|r| r.0 > 0.0 && r.1 < 0.05) {
            out.insert(format!("MTF截止频率_lp_mm_视场{k}"), json!(cut));
        }
    }
    out
}

pub fn parse_longitudinal(text: &str) -> Map<String, Value> {
    let mut wl: Option<Vec<f64>> = None;
    let mut rows: Vec<(f64, Vec<f64>)> = Vec::new();

    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.is_empty() {
            continue;
        }
        if p[0].starts_with("Rel.") {
            let cand: Vec<f64> = p[1..]
                .iter()
                .filter_map(|x| x.parse::<f64>().ok())
                .collect();
            if !cand.is_empty() {
                wl = Some(cand);
            }
            continue;
        }
        let Some(ref wls) = wl else { continue };
        if p.len() != wls.len() + 1 {
            continue;
        }
        if let Ok(pupil) = p[0].parse::<f64>() {
            let vals: Option<Vec<f64>> = p[1..].iter().map(|v| v.parse::<f64>().ok()).collect();
            if let Some(vs) = vals {
                rows.push((pupil, vs));
            }
        }
    }

    let mut out = Map::new();
    let (Some(wls), Some((_, axis))) = (wl, rows.first()) else {
        return out;
    };
    let min_v = axis.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = axis.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    out.insert(
        "轴向色差_mm".to_string(),
        json!(((max_v - min_v) * 10000.0).round() / 10000.0),
    );
    let mut map = Map::new();
    for (w, v) in wls.iter().zip(axis.iter()) {
        map.insert(format!("{w:.4}"), json!(v));
    }
    out.insert("各波长焦点_mm".to_string(), Value::Object(map));
    out
}

pub fn parse_lateral_color(text: &str) -> Map<String, Value> {
    let mut vals = Vec::new();
    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.len() == 2 {
            if let (Ok(f), Ok(v)) = (p[0].parse::<f64>(), p[1].parse::<f64>()) {
                if (0.0..=1.5).contains(&f) {
                    vals.push(v.abs());
                }
            }
        }
    }
    let mut out = Map::new();
    if let Some(max_v) = vals.into_iter().reduce(f64::max) {
        out.insert(
            "倍率色差_um".to_string(),
            json!((max_v * 10000.0).round() / 10000.0),
        );
    }
    out
}

const SEIDEL_KEYS: [&str; 7] = [
    "S1球差",
    "S2彗差",
    "S3像散",
    "S4场曲",
    "S5畸变",
    "CLA轴向色差",
    "CT倍率色差",
];

pub fn parse_seidel(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let mut started = false;
    for line in text.lines() {
        let s = line.trim();
        if !started {
            started = s.contains("SPHA");
            continue;
        }
        let nums: Vec<f64> = RE_NUM
            .find_iter(s)
            .filter_map(|m| m.as_str().parse::<f64>().ok())
            .collect();
        if nums.len() < 7 {
            continue;
        }
        out.clear();
        for (k, &v) in SEIDEL_KEYS.iter().zip(nums.iter().take(7)) {
            out.insert((*k).to_string(), json!((v * 1e6).round() / 1e6));
        }
        if s.starts_with("累计") || s.starts_with("Cumulative") {
            break;
        }
    }
    if out.is_empty() {
        out.insert(
            "赛德尔说明".to_string(),
            json!("没读到赛德尔系数表:分析没跑成,先看视场和波长设了没有"),
        );
    }
    out
}

pub fn parse_field_curvature(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(c) = RE_MAX_DIST.captures(text) {
        if let Ok(v) = c[1].parse::<f64>() {
            out.insert("最大畸变_pct".to_string(), json!(v));
        }
    }
    if let Some(c) = RE_DIST_FL.captures(text) {
        if let Ok(v) = c[1].parse::<f64>() {
            out.insert("畸变焦距_mm".to_string(), json!(v));
        }
    }
    let mut rows: Vec<[f64; 6]> = Vec::new();
    for line in text.lines() {
        let cleaned = line.replace('%', "");
        let p: Vec<&str> = cleaned.split_whitespace().collect();
        if p.len() == 6 {
            let parsed: Option<Vec<f64>> = p.iter().map(|x| x.parse::<f64>().ok()).collect();
            if let Some(v) = parsed {
                rows.push([v[0], v[1], v[2], v[3], v[4], v[5]]);
            }
        }
    }
    if let Some(worst) = rows.iter().max_by(|a, b| a[0].abs().total_cmp(&b[0].abs())) {
        out.insert(
            "最大视场_度".to_string(),
            json!((worst[0].abs() * 10000.0).round() / 10000.0),
        );
        out.insert(
            "场曲_mm_最大视场".to_string(),
            json!(((worst[1] - worst[2]) * 1e6).round() / 1e6),
        );
    }
    if out.is_empty() {
        out.insert(
            "场曲说明".to_string(),
            json!("场曲/畸变分析没给出数据行:先对焦再跑一次"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cardinal_zh_and_en() {
        let zh = "焦长 :  -192.855704  192.855704\n";
        assert_eq!(parse_cardinal(zh)["EFL_mm"], json!(192.855704));
        let en = "Focal Length: -108.031 108.031\n";
        assert_eq!(parse_cardinal(en)["EFL_mm"], json!(108.031));
        let err = "基点计算错误";
        assert!(parse_cardinal(err).contains_key("EFL_error"));
    }

    #[test]
    fn test_parse_spot_takes_worst_field() {
        let txt = "RMS光斑半径 : 12.34\nRMS光斑半径 : 45.67\nRMS光斑半径 : 20.1\n";
        assert_eq!(parse_spot(txt)["RMS光斑半径_um"], json!(45.67));
    }

    #[test]
    fn test_parse_rayfan_and_mtf() {
        let rf = "子午光扇，视场号1 = 0.0000 (度)\n-1.0000 -18.5\n0.0000 0.0\n1.0000 18.5\n";
        let r = parse_rayfan(rf);
        assert_eq!(r["RayFan_子午_视场1_下缘"], json!(-18.5));
        assert_eq!(r["RayFan_子午_视场1_上缘"], json!(18.5));

        let mtf = "视场：0.00, 0.00 (度)\n0.0 1.0 1.0\n30.0 0.612 0.598\n50.0 0.345 0.310\n80.0 0.020 0.010\n";
        let m = parse_mtf(mtf);
        assert_eq!(m["MTF@30lp_mm_子午_视场0.00,0.00"], json!(0.612));
        assert_eq!(m["MTF@50lp_mm_弧矢_视场0.00,0.00"], json!(0.31));
        assert_eq!(m["MTF截止频率_lp_mm_视场0.00,0.00"], json!(80.0));
    }

    #[test]
    fn test_parse_color_and_seidel() {
        let lon = "Rel. 光瞳 0.4861 0.5876 0.6563\n0.0000 -0.1200 0.0000 0.0800\n";
        let c = parse_longitudinal(lon);
        assert_eq!(c["轴向色差_mm"], json!(0.2));

        let seidel = "表面 SPHA S1 COMA S2\n1 0.1 0.2 0.3 0.4 0.5 0.6 0.7\n累计 0.123 0.045 -0.01 0.02 0.001 0.005 -0.002\n";
        let s = parse_seidel(seidel);
        assert_eq!(s["S1球差"], json!(0.123));
        assert_eq!(s["CT倍率色差"], json!(-0.002));
    }

    #[test]
    fn test_resolve_analysis_window_aliases() {
        let avail: Vec<String> = [
            "StandardSpot",
            "FftMtf",
            "Draw2D",
            "Draw3D",
            "HuygensPsf",
            "RayFan",
            "OpticalPathFan",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(resolve_analysis_name("点列图", &avail).0.as_deref(), Some("StandardSpot"));
        assert_eq!(resolve_analysis_name("点内图", &avail).0.as_deref(), Some("StandardSpot"));
        assert_eq!(resolve_analysis_name("点列图窗口", &avail).0.as_deref(), Some("StandardSpot"));
        assert_eq!(resolve_analysis_name("MTF曲线图", &avail).0.as_deref(), Some("FftMtf"));
        assert_eq!(resolve_analysis_name("FFT MTF 曲线", &avail).0.as_deref(), Some("FftMtf"));
        assert_eq!(resolve_analysis_name("3D布局图", &avail).0.as_deref(), Some("Draw3D"));
        assert_eq!(resolve_analysis_name("光路图", &avail).0.as_deref(), Some("Draw2D"));
        assert_eq!(resolve_analysis_name("惠更斯PSF", &avail).0.as_deref(), Some("HuygensPsf"));
    }
}
