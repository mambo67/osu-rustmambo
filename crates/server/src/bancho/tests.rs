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

#[test]
fn channel_join_decision_handles_special_channels() {
    use super::{decide_channel_join, ChannelJoinDecision::*};
    assert_eq!(decide_channel_join("#lobby", false, false, false), Join);
    assert_eq!(
        decide_channel_join("#multiplayer", true, false, false),
        Join
    );
    assert_eq!(
        decide_channel_join("#multiplayer", false, false, false),
        Ignore
    );
    assert_eq!(decide_channel_join("#spectator", false, true, false), Join);
    assert_eq!(
        decide_channel_join("#spectator", false, false, false),
        Ignore
    );
    assert_eq!(decide_channel_join("#osu", false, false, true), Join);
    assert_eq!(decide_channel_join("#nope", false, false, false), Kick);
    // A DB row can never make a room-scoped channel joinable outside a room.
    assert_eq!(
        decide_channel_join("#multiplayer", false, false, true),
        Ignore
    );
}
