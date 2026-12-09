pragma Singleton
import QtQuick

// Small text formatting shared by the pages.
QtObject {
    /// 83000 -> "1:23"; an hour or more -> "1:02:03".
    function mmss(ms) {
        const total = Math.max(0, Math.floor(ms / 1000))
        const s = total % 60
        const m = Math.floor(total / 60) % 60
        const h = Math.floor(total / 3600)
        const two = n => (n < 10 ? "0" : "") + n
        return h > 0 ? h + ":" + two(m) + ":" + two(s) : Math.floor(total / 60) + ":" + two(s)
    }
}
