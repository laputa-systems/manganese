use std::num::NonZeroU64;

use devtools_endpoint::endpoint::EventPublisher;
use devtools_endpoint::handler::Session;
use devtools_endpoint::registry::{IdSource, RandomIds};
use web_protocol::{FrameDocument, LocalFrame};

use super::{Result, Tab};

pub(in crate::devtools) struct LocalIdentity {
    key: NonZeroU64,
    document: FrameDocument,
    frame: String,
    loader: String,
}

impl Tab {
    pub(in crate::devtools) fn detach_removed_frames(&mut self, events: &EventPublisher, children: &[LocalFrame]) {
        self.local_frames.retain(|prior| {
            if children.iter().any(|child| child.key == prior.key) { return true; }
            events.publish_page(&Session::Page(self.frame.clone()), &format!(
                r#"{{"method":"Page.frameDetached","params":{{"frameId":"{}","reason":"remove"}}}}"#, prior.frame,
            ));
            false
        });
    }

    pub(in crate::devtools) fn check_local_frames(&mut self, events: &EventPublisher) -> std::io::Result<()> {
        if self.local_frames.is_empty() { return Ok(()); }
        match self.page.local_frames() {
            Ok(children) => self.detach_removed_frames(events, &children),
            // A partial inventory cannot establish that a known child was removed.
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(super) fn frame_tree(&mut self, events: &EventPublisher) -> Result<String> {
        let children = self.page.local_frames()?;
        self.detach_removed_frames(events, &children);
        let mut tree = format!(r#"{{"frameTree":{{"frame":{}"#, self.frame_info());
        let mut live = Vec::with_capacity(children.len());
        for child in children {
            let previous = self.local_frames.iter().find(|prior| prior.key == child.key);
            let (frame, loader, url) = match child.document {
                FrameDocument::Fetched(serial) => {
                    let load = self.page.child_load(serial)?;
                    (load.frame.clone(), load.loader.clone(), load.url.as_str())
                }
                FrameDocument::Blank | FrameDocument::Inline => {
                    let frame = previous.map_or_else(|| RandomIds.target_id(), |prior| prior.frame.clone());
                    let loader = previous.filter(|prior| prior.document == child.document)
                        .map_or_else(|| RandomIds.target_id(), |prior| prior.loader.clone());
                    let url = if child.document == FrameDocument::Blank { "about:blank" } else { "about:srcdoc" };
                    (frame, loader, url)
                }
            };
            tree.push_str(if live.is_empty() { r#","childFrames":["# } else { "," });
            tree.push_str(r#"{"frame":"#);
            tree.push_str(&self.describe_frame(&frame, &loader, url, Some(&child.name)));
            tree.push('}');
            live.push(LocalIdentity { key: child.key, document: child.document, frame, loader });
        }
        if !live.is_empty() { tree.push(']'); }
        tree.push_str("}}");
        self.local_frames = live;
        Ok(tree)
    }
}
