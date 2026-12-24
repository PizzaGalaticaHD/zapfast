//! Sending a motion photo: the picture marked as the still of a moving photo,
//! and its video as the photo's associated child, the same shape ZapFast reads
//! on receipt ([`super::motion_clip`]). whatsapp-rust has no helper for it, so
//! the two messages are built here from its protobuf types.

use std::path::PathBuf;

use whatsapp_rust::prelude::{MessageField, wa};
use whatsapp_rust::waproto::protobuf::Message as _;

/// A motion photo's video, uploaded and waiting for its photo to be filed.
#[derive(Debug)]
pub struct PendingClip {
    /// The video's protobuf, as the archive keeps a received clip.
    pub(crate) raw: Vec<u8>,
    /// The child message that follows the photo.
    pub(crate) child: wa::Message,
    /// The clip in the media cache, so our own photo plays it at once.
    pub(crate) path: Option<PathBuf>,
}

/// Marks an outgoing photo's protobuf as the still of a motion photo.
pub(super) fn mark_parent(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut message = wa::Message::decode_from_slice(raw).map_err(|error| error.to_string())?;
    let image = message
        .image_message
        .as_option_mut()
        .ok_or_else(|| "A motion photo needs a photo".to_owned())?;
    image.context_info.get_or_insert_default().paired_media_type =
        Some(wa::context_info::PairedMediaType::MOTION_PHOTO_PARENT);
    Ok(message.encode_to_vec())
}

/// The clip of the photo `parent` in `chat`: what the archive keeps, and the
/// child message to send after the photo.
pub(super) fn clip_of(
    mut video: wa::message::VideoMessage,
    chat: &str,
    parent: &str,
) -> (Vec<u8>, wa::Message) {
    video.context_info.get_or_insert_default().paired_media_type =
        Some(wa::context_info::PairedMediaType::MOTION_PHOTO_CHILD);
    let mut inner = wa::Message::default();
    inner.video_message = MessageField::some(video);
    let raw = inner.encode_to_vec();

    let mut key = wa::MessageKey::default();
    key.remote_jid = Some(chat.to_owned());
    key.from_me = Some(true);
    key.id = Some(parent.to_owned());
    let mut association = wa::MessageAssociation::default();
    association.association_type = Some(wa::message_association::AssociationType::MOTION_PHOTO);
    association.parent_message_key = MessageField::some(key);
    let mut context = wa::MessageContextInfo::default();
    context.message_association = MessageField::some(association);
    let mut wrapper = wa::message::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    let mut child = wa::Message::default();
    child.associated_child_message = MessageField::some(wrapper);
    child.message_context_info = MessageField::some(context);
    (raw, child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_we_send_reads_back_as_a_motion_photo() {
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(wa::message::ImageMessage::default());
        let raw = mark_parent(&photo.encode_to_vec()).expect("a photo");
        let photo = wa::Message::decode_from_slice(&raw).expect("decodes");
        assert!(matches!(
            super::super::classify(&photo),
            Some(crate::model::Content::Image {
                motion: Some(_),
                ..
            })
        ));

        let mut video = wa::message::VideoMessage::default();
        video.mimetype = Some("video/mp4".into());
        let (clip, child) = clip_of(video, "1@s.whatsapp.net", "photo-id");
        assert_eq!(super::super::classify(&child), None, "never a message");
        let (parent, read) = super::super::motion_clip(&child).expect("a clip");
        assert_eq!(parent, "photo-id");
        assert_eq!(read, clip);
    }

    #[test]
    fn the_caption_and_mentions_stay_with_the_photo() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("Caption fixture".into());
        image.context_info.get_or_insert_default().mentioned_jid = vec!["1@s.whatsapp.net".into()];
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(image);
        let raw = mark_parent(&photo.encode_to_vec()).expect("a photo");
        let photo = wa::Message::decode_from_slice(&raw).expect("decodes");
        let image = photo.image_message.as_option().expect("a photo");
        assert_eq!(image.caption.as_deref(), Some("Caption fixture"));
        let context = image.context_info.as_option().expect("its context");
        assert_eq!(context.mentioned_jid, ["1@s.whatsapp.net"]);
        assert!(context.paired_media_type.is_some());

        let video = wa::message::VideoMessage::default();
        let (_, child) = clip_of(video, "1@s.whatsapp.net", "photo-id");
        let video = child
            .associated_child_message
            .as_option()
            .and_then(|wrapper| wrapper.message.as_option())
            .and_then(|inner| inner.video_message.as_option())
            .expect("its video");
        assert_eq!(video.caption, None);
    }

    #[test]
    fn only_a_photo_can_be_a_motion_photo() {
        assert!(mark_parent(&wa::Message::default().encode_to_vec()).is_err());
    }
}
