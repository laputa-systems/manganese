use std::num::NonZeroU64;

use devtools_endpoint::registry::{IdSource, RandomIds};
use web_protocol::FrameDocument;

use super::{Result, Tab};

pub(in crate::devtools) struct LocalIdentity {
    key: NonZeroU64,
    document: FrameDocument,
    frame: String,
    loader: String,
}

impl Tab {
    pub(super) fn frame_tree(&mut self) -> Result<String> {
        let children = self.page.local_frames()?;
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
