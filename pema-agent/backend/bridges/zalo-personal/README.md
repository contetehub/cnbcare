# zalo-personal bridge

Placeholder owned by package C2: a small Node sidecar around `zca-js` for the personal-account
Zalo channel (the main proactive channel while there is no OA/ZNS). It must stay behind
`ChannelPort`, be off by default (`ZALO_PERSONAL_ENABLED`), use a secondary account, enforce the
daily proactive cap, random gap and send window, expose a kill switch, and encrypt credentials.
