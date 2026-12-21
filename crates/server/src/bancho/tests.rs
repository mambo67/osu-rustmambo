use super::commands::*;

#[test]
fn parse_osu_np_links() {
    assert_eq!(
        parse_np_message("[https://osu.ppy.sh/b/75 Kenji Ninuma - DISCO PRINCE [Normal]]"),
        Some((75, None))
    );
    assert_eq!(
            parse_np_message(
                "is listening to [https://osu.ppy.sh/beatmapsets/1#osu/75 Kenji Ninuma - DISCO PRINCE] +HDHR"
            ),
            Some((75, Some(8 | 16)))
        );
    assert_eq!(
        parse_np_message("is playing [https://osu.ppy.sh/beatmaps/961944 Map] +DT"),
        Some((961944, Some(64)))
    );
}
