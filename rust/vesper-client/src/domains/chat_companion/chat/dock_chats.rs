//! Request descriptor builders for `/api/v1/dock-chats` (`DockChatsAPI.swift`).

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockChatsListSpec {
    pub method: String,
    pub template: String,
    pub path: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockChatsAddSpec {
    pub method: String,
    pub template: String,
    pub path: String,
    pub scope: String,
    pub chat_id: String,
}

#[uniffi::export]
pub fn cc_chat_dock_chats_list_spec(scope: String) -> CcChatDockChatsListSpec {
    CcChatDockChatsListSpec {
        method: "GET".into(),
        template: "/dock-chats".into(),
        path: "/api/v1/dock-chats".into(),
        scope,
    }
}

#[uniffi::export]
pub fn cc_chat_dock_chats_add_spec(scope: String, chat_id: String) -> CcChatDockChatsAddSpec {
    CcChatDockChatsAddSpec {
        method: "POST".into(),
        template: "/dock-chats".into(),
        path: "/api/v1/dock-chats".into(),
        scope,
        chat_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_dock_chats_specs() {
        let list = cc_chat_dock_chats_list_spec("app:work".into());
        assert_eq!(list.method, "GET");
        assert_eq!(list.path, "/api/v1/dock-chats");
        assert_eq!(list.scope, "app:work");

        let add = cc_chat_dock_chats_add_spec("page:123".into(), "c1".into());
        assert_eq!(add.method, "POST");
        assert_eq!(add.chat_id, "c1");
    }
}
