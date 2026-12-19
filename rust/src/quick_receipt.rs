//! One bounded capture. Report annotations are deliberately separate from channel text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Channel { #[default] Report, Stdout, Stderr }

#[derive(Default, Debug)]
pub(crate) struct Stream {
    pub text: String,
    pub truncated: bool,
    pub read_error: bool,
    pub open: bool,
    pub uncertain_encoding: bool,
}

impl Stream {
    fn append_report(&self, dest: &mut String) {
        dest.push_str(&self.text);
        if self.truncated { dest.push_str("\n［超出显示上限］"); }
        if self.read_error { dest.push_str("\n［部分输出无法读取］"); }
        else if self.open { dest.push_str("\n［输出通道尚未关闭；仅显示指令退出时已收到的内容］"); }
    }
    pub(crate) fn copyable(&self) -> bool {
        !self.text.is_empty() && !self.uncertain_encoding && !self.text.contains('\0')
    }
    pub(crate) fn notice(&self, interrupted: bool) -> String {
        let mut notes = Vec::new();
        if self.truncated { notes.push("已达截取上限"); }
        if self.read_error { notes.push("读取不完整"); }
        else if self.open { notes.push("退出时通道仍未关闭"); }
        if interrupted { notes.push("指令中断，仅显示已收到的部分"); }
        if self.uncertain_encoding { notes.push("编码不确定，仅供查看"); }
        if self.text.contains('\0') { notes.push("含空字符，仅供查看"); }
        if self.text.is_empty() { notes.push("没有捕获到文字"); }
        if notes.is_empty() { return "仅显示该通道；复制时保留原始文本换行。".into(); }
        notes.join("；")
    }
}

pub(crate) enum End { Exit { code: Option<i32>, success: bool }, Interrupted(&'static str) }

pub(crate) struct Channels {
    pub stdout: Stream,
    pub stderr: Stream,
    pub interrupted: bool,
}
impl Channels {
    pub(crate) fn stream(&self, channel: Channel) -> Option<&Stream> {
        match channel { Channel::Report => None, Channel::Stdout => Some(&self.stdout), Channel::Stderr => Some(&self.stderr) }
    }

    /// Identical to the original public process report, including annotations, whitespace,
    /// non-zero exit errors, and the absence of a stderr delimiter for an empty stream.
    pub(crate) fn report(&self, end: End) -> Result<String, String> {
        let mut combined = String::new();
        self.stdout.append_report(&mut combined);
        if !self.stderr.text.is_empty() || self.stderr.open || self.stderr.read_error || self.stderr.truncated {
            combined.push_str("\n[stderr]\n");
            self.stderr.append_report(&mut combined);
        }
        match end {
            End::Interrupted(reason) if combined.is_empty() => Err(reason.into()),
            End::Interrupted(reason) => Err(format!("{reason}\n\n［未完成的输出］\n{combined}")),
            End::Exit { code, success } => {
                let report = format!("退出码：{}\n\n{combined}", code.map(|n| n.to_string()).unwrap_or_else(|| "?".into()));
                if success { Ok(report) } else { Err(report) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_and_channels_never_parse_each_others_markers_or_strip_payload() {
        let json = " {\"note\":\"[stderr]\"}\n";
        let channels = Channels { stdout: Stream { text: json.into(), ..Default::default() },
            stderr: Stream { text: "warning\r\n".into(), ..Default::default() }, interrupted: false };
        let expected = format!("退出码：7\n\n{json}\n[stderr]\nwarning\r\n");
        assert_eq!(channels.report(End::Exit { code: Some(7), success: false }), Err(expected));
        assert_eq!(channels.stream(Channel::Stdout).unwrap().text, json);
        assert_eq!(channels.stream(Channel::Stderr).unwrap().text, "warning\r\n");
        assert!(channels.stream(Channel::Report).is_none());
        assert!(channels.stdout.copyable());
    }
    #[test]
    fn flags_stay_outside_data_and_incomplete_is_not_complete() {
        let channels = Channels { stdout: Stream { text: " ".into(), truncated: true, ..Default::default() },
            stderr: Stream { read_error: true, ..Default::default() }, interrupted: true };
        assert_eq!(channels.report(End::Interrupted("取消")), Err("取消\n\n［未完成的输出］\n \n［超出显示上限］\n[stderr]\n\n［部分输出无法读取］".into()));
        assert_eq!(channels.stdout.text, " ");
        assert!(channels.stdout.copyable() && !channels.stderr.copyable());
        assert!(channels.stdout.notice(true).contains("截取上限"));
        assert!(!Stream { text: "x\0y".into(), ..Default::default() }.copyable());
        assert!(!Stream { text: "�".into(), uncertain_encoding: true, ..Default::default() }.copyable());
    }
}
