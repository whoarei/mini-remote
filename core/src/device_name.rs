//! The public LAN label is a per-user preference, independent of bindings.
use anyhow::{ensure, Context, Result};
use rand::seq::SliceRandom;
use std::{collections::HashSet, fs, io::Write, path::Path};

#[rustfmt::skip]
const ADJECTIVES: [&str; 128] = [
    "好奇", "机灵", "温柔", "勇敢", "聪明", "快乐", "热心", "友善",
    "安静", "活泼", "开朗", "大方", "诚实", "认真", "耐心", "细心",
    "勤快", "灵巧", "敏捷", "轻盈", "优雅", "神气", "帅气", "漂亮",
    "可爱", "乖巧", "呆萌", "淘气", "顽皮", "俏皮", "调皮", "伶俐",
    "害羞", "腼腆", "淡定", "从容", "悠闲", "自在", "洒脱", "沉稳",
    "乐观", "自信", "坚定", "果断", "可靠", "忠诚", "仗义", "坦率",
    "温暖", "阳光", "灿烂", "明朗", "闪亮", "耀眼", "缤纷", "多彩",
    "清爽", "爽朗", "清新", "清秀", "惬意", "慵懒", "困倦", "迷糊",
    "贪吃", "贪玩", "爱笑", "勤奋", "俏丽", "文静", "豪爽", "热情",
    "开心", "得意", "兴奋", "满足", "幸福", "幸运", "甜蜜", "欢乐",
    "圆滚滚", "毛茸茸", "胖乎乎", "软绵绵", "暖洋洋", "懒洋洋", "慢悠悠", "乐呵呵",
    "笑眯眯", "喜滋滋", "美滋滋", "兴冲冲", "亮晶晶", "香喷喷", "软乎乎", "甜丝丝",
    "雪白", "金黄", "火红", "蔚蓝", "翠绿", "橙黄", "银白", "漆黑",
    "灵动", "矫健", "结实", "健壮", "威风", "威武", "英勇", "潇洒",
    "专注", "冷静", "低调", "细腻", "体贴", "贴心", "温和", "善良",
    "神秘", "奇妙", "有趣", "幽默", "风趣", "浪漫", "自由", "独立",
];
#[rustfmt::skip]
const ANIMALS: [&str; 256] = [
    "水獭", "海獭", "海豹", "海狮", "海豚", "海象", "虎鲸", "蓝鲸",
    "海龟", "章鱼", "乌贼", "海马", "海星", "水母", "螃蟹", "龙虾",
    "金鱼", "鲤鱼", "河豚", "鲸鲨", "小丑鱼", "飞鱼", "鳗鱼", "鲨鱼",
    "熊猫", "小熊猫", "北极熊", "棕熊", "黑熊", "考拉", "树懒", "袋鼠",
    "松鼠", "仓鼠", "田鼠", "龙猫", "刺猬", "浣熊", "河狸", "水豚",
    "狐狸", "耳廓狐", "北极狐", "雪豹", "猎豹", "老虎", "狮子", "灰狼",
    "大象", "犀牛", "河马", "长颈鹿", "斑马", "骆驼", "羊驼", "野牛",
    "梅花鹿", "驯鹿", "麋鹿", "羚羊", "山羊", "绵羊", "牦牛", "野猪",
    "兔子", "小猫", "小狗", "小马", "小猪", "小牛", "毛驴", "小羊",
    "柴犬", "柯基", "哈士奇", "金毛", "萨摩耶", "橘猫", "暹罗猫", "布偶猫",
    "猴子", "猩猩", "狒狒", "狐猴", "穿山甲", "蝙蝠", "獾", "雪貂",
    "企鹅", "鹦鹉", "猫头鹰", "孔雀", "天鹅", "火烈鸟", "鹈鹕", "鸵鸟",
    "麻雀", "燕子", "喜鹊", "乌鸦", "鸽子", "黄鹂", "百灵鸟", "啄木鸟",
    "白鹭", "丹顶鹤", "海鸥", "老鹰", "蜂鸟", "鸳鸯", "小鸡", "小鸭",
    "乌龟", "青蛙", "壁虎", "蜥蜴", "变色龙", "鳄鱼", "蝾螈", "蜗牛",
    "蝴蝶", "蜜蜂", "蜻蜓", "瓢虫", "萤火虫", "蚂蚁", "蟋蟀", "螳螂",
    "白鲸", "独角鲸", "座头鲸", "江豚", "儒艮", "海牛", "海狗", "象海豹",
    "翻车鱼", "旗鱼", "剑鱼", "蝠鲼", "锤头鲨", "蝴蝶鱼", "神仙鱼", "灯笼鱼",
    "比目鱼", "弹涂鱼", "狮子鱼", "鳐鱼", "鳟鱼", "鲈鱼", "鲟鱼", "金枪鱼",
    "海兔", "海胆", "海葵", "海参", "扇贝", "鹦鹉螺", "寄居蟹", "招潮蟹",
    "猞猁", "云豹", "美洲狮", "薮猫", "狞猫", "兔狲", "豹猫", "沙猫",
    "赤狐", "沙狐", "貉", "豺", "狐獴", "蜜獾", "紫貂", "香鼬",
    "狨猴", "金丝猴", "长臂猿", "眼镜猴", "卷尾猴", "松鼠猴", "猕猴", "山魈",
    "袋熊", "袋獾", "蜜袋鼯", "鸭嘴兽", "针鼹", "食蚁兽", "犰狳", "貘",
    "旱獭", "花栗鼠", "鼯鼠", "跳鼠", "睡鼠", "豚鼠", "豪猪", "鼠兔",
    "雪兔", "野驴", "野马", "羚牛", "盘羊", "岩羊", "角马", "瞪羚",
    "黇鹿", "马鹿", "狍子", "驼鹿", "麂子", "长颈羚", "霍加狓", "水牛",
    "翠鸟", "戴胜", "雨燕", "文鸟", "布谷鸟", "画眉", "白头鹎", "知更鸟",
    "朱鹮", "琵鹭", "灰鹤", "白鹳", "苍鹭", "鸬鹚", "海鹦", "信天翁",
    "巨嘴鸟", "犀鸟", "极乐鸟", "琴鸟", "园丁鸟", "鹌鹑", "锦鸡", "松鸡",
    "游隼", "红隼", "鱼鹰", "金雕", "雪鸮", "仓鸮", "鹞子", "鸢",
    "树蛙", "雨蛙", "大鲵", "鬣蜥", "陆龟", "玳瑁", "独角仙", "竹节虫",
];

pub fn suggest(taken: &HashSet<String>) -> Result<String> {
    let used: HashSet<_> = taken
        .iter()
        .filter_map(|name| name.rsplit('的').next())
        .collect();
    let mut animals: Vec<_> = ANIMALS
        .iter()
        .copied()
        .filter(|animal| !used.contains(animal))
        .collect();
    // Reuse animals only once every animal is represented.
    if animals.is_empty() {
        animals.extend(ANIMALS);
    }
    let mut rng = rand::rng();
    animals.shuffle(&mut rng);
    let mut adjectives = ADJECTIVES;
    adjectives.shuffle(&mut rng);
    for animal in animals {
        for adjective in &adjectives {
            let name = format!("{adjective}的{animal}");
            if !taken.contains(&name) {
                return Ok(name);
            }
        }
    }
    anyhow::bail!("可选名称已用完，请手动输入")
}

pub(crate) fn hostname() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(target_os = "android")]
    let name = String::from("Android");
    #[cfg(not(any(windows, target_os = "android")))]
    let name = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    name.trim().to_owned()
}

// Single spaces are permitted inside a name. Keep line-based worker messages
// unambiguous and exclude markup, control characters and invisible formatting.
pub(crate) fn valid(name: &str) -> bool {
    (1..=32).contains(&name.chars().count())
        && name.trim() == name
        && !name.contains("  ")
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | ' ' | '.' | '_' | '-')
        })
}

fn load_or_generate(path: &Path) -> Result<Option<String>> {
    let name = match fs::read_to_string(path) {
        Ok(name) => name,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // The UI, presence and control workers can all start together.
            // Publish one complete file without overwriting another writer.
            let name = suggest(&HashSet::new())?;
            match stage(path, &name)?.persist_noclobber(path) {
                Ok(_) => name,
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    fs::read_to_string(path)?
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(e) => return Err(e.into()),
    };
    // An empty file records an explicit choice to follow the system hostname.
    if name.is_empty() {
        return Ok(None);
    }
    ensure!(valid(&name), "设备名称无效");
    Ok(Some(name))
}

#[cfg(windows)]
static SERVICE_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(windows)]
pub fn set_service_name(name: String) -> Result<()> {
    ensure!(valid_peer(&name) && SERVICE_NAME.set(name).is_ok());
    Ok(())
}

pub(crate) fn custom() -> Option<String> {
    #[cfg(windows)]
    if let Some(name) = SERVICE_NAME.get() {
        return Some(name.clone());
    }
    crate::desktop::config_dir()
        .and_then(|dir| {
            let path = dir.join("device-name");
            if !path.try_exists()? {
                if let Some(serde_json::Value::String(name)) = crate::storage::read_file(&path) {
                    ensure!(name.is_empty() || valid(&name));
                    stage(&path, &name)?.persist_noclobber(&path).ok();
                }
            }
            let result = load_or_generate(&path)?;
            if crate::storage::read_file(&path).as_ref()
                != Some(&serde_json::json!(result.as_deref().unwrap_or("")))
            {
                let _ = crate::storage::mirror(&path);
            }
            Ok(result)
        })
        // A read or write failure must not expose the system hostname.
        .unwrap_or_else(|_| Some("mini-remote".to_owned()))
}

fn stage(path: &Path, name: &str) -> Result<tempfile::NamedTempFile> {
    let dir = path.parent().context("找不到用户配置目录")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(name.as_bytes())?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn write(path: &Path, name: &str) -> Result<()> {
    stage(path, name)?.persist(path)?;
    Ok(())
}

pub fn save(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(
        name.is_empty() || valid(name),
        "最多 32 个字符，允许中英文、数字、单个空格和 . _ -"
    );
    write(&crate::desktop::config_dir()?.join("device-name"), name)
        .context("无法保存设备名称，请检查配置目录权限")?;
    let _ = crate::storage::mirror(&crate::desktop::config_dir()?.join("device-name"));
    Ok(if name.is_empty() {
        hostname()
    } else {
        name.to_owned()
    })
}

// Old releases can advertise or enroll with a 64-byte ASCII hostname.
fn legacy(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub fn valid_peer(name: &str) -> bool {
    valid(name) || legacy(name)
}

// Don't reveal the system hostname when a custom label is incompatible
// with the receiving host's older enrollment protocol.
pub fn enrollment(utf8: bool, fallback: &str) -> String {
    let name = custom().unwrap_or_else(hostname);
    if legacy(&name) || (utf8 && valid(&name)) {
        name
    } else {
        fallback.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_suggestions_are_distinct_and_safe() {
        let mut names = HashSet::new();
        for animal in ANIMALS {
            for adjective in ADJECTIVES {
                let name = format!("{adjective}的{animal}");
                assert!(valid(&name) && valid_peer(&name));
                assert!(names.insert(name));
            }
        }
        assert_eq!(names.len(), 32_768);
        assert!(suggest(&names).is_err());
        names.remove("好奇的水獭");
        assert_eq!(suggest(&names).unwrap(), "好奇的水獭");
    }

    #[test]
    fn suggestions_use_every_animal_before_repeating_one() {
        let mut taken = HashSet::from(["机灵的狐猴".to_owned(), "温柔的狐猴".to_owned()]);
        let mut seen = HashSet::from(["狐猴".to_owned()]);
        while seen.len() < ANIMALS.len() {
            let name = suggest(&taken).unwrap();
            let (adjective, animal) = name.split_once('的').unwrap();
            assert!(ADJECTIVES.contains(&adjective) && ANIMALS.contains(&animal));
            assert!(seen.insert(animal.to_owned()), "重复的动物：{animal}");
            assert!(taken.insert(name));
        }
        assert!(taken.insert(suggest(&taken).unwrap()));
    }

    #[test]
    fn only_bounded_printable_names_cross_the_wire() {
        assert!(valid("书房 PC-02_测试.1"));
        assert!(valid(&"猫".repeat(32)));
        assert!(!valid_peer(&"猫".repeat(33)));
        assert!(valid_peer(&"a".repeat(64)));
        assert!(!valid_peer(&"a".repeat(65)));
        for bad in [
            "",
            " ",
            " 尾",
            "头 ",
            "两  个",
            "\t",
            "a\nb",
            "a\0",
            "<b>",
            "a\u{202e}b",
            "a\u{200b}b",
        ] {
            assert!(!valid_peer(bad));
        }
    }

    #[test]
    fn new_and_upgraded_profiles_get_one_persistent_name() -> Result<()> {
        for upgraded in [false, true] {
            let dir = tempfile::tempdir()?;
            let profile = dir.path().join("mini-remote");
            let path = profile.join("device-name");
            if upgraded {
                fs::create_dir(&profile)?;
                fs::write(profile.join("access.json"), "{}")?;
            }
            let name = load_or_generate(&path)?.unwrap();
            let (adjective, animal) = name.split_once('的').unwrap();
            assert!(ADJECTIVES.contains(&adjective) && ANIMALS.contains(&animal));
            assert_eq!(fs::read_to_string(&path)?, name);
            assert_eq!(load_or_generate(&path)?, Some(name));
            if upgraded {
                assert_eq!(fs::read_to_string(profile.join("access.json"))?, "{}");
            }
        }
        Ok(())
    }

    #[test]
    fn simultaneous_first_reads_agree() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-name");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        load_or_generate(&path).unwrap().unwrap()
                    })
                })
                .collect();
            for worker in workers {
                assert_eq!(worker.join().unwrap(), fs::read_to_string(&path).unwrap());
            }
        });
    }

    #[test]
    fn preserve_existing_names_and_remember_an_explicit_reset() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("device-name");
        fs::write(&path, "书房 PC")?;
        assert_eq!(load_or_generate(&path)?.as_deref(), Some("书房 PC"));
        write(&path, "慢悠悠的树懒")?;
        assert_eq!(load_or_generate(&path)?.as_deref(), Some("慢悠悠的树懒"));
        write(&path, "")?;
        assert!(load_or_generate(&path)?.is_none());
        assert!(load_or_generate(&path)?.is_none());
        fs::write(&path, "broken\nrecord")?;
        assert!(load_or_generate(&path).is_err());
        assert_eq!(fs::read_to_string(&path)?, "broken\nrecord");
        Ok(())
    }
}
