use pam_client::{Context, ConversationHandler, ErrorCode, Flag};
use std::ffi::{CStr, CString};
use zeroize::Zeroizing;

pub(super) struct CodeConversation {
    code: Zeroizing<String>,
    used: bool,
}

impl CodeConversation {
    pub(super) fn new(code: Zeroizing<String>) -> Self {
        Self { code, used: false }
    }
}

impl ConversationHandler for CodeConversation {
    fn prompt_echo_on(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        Err(ErrorCode::CONV_ERR)
    }

    fn prompt_echo_off(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        if self.used {
            return Err(ErrorCode::CONV_ERR);
        }
        self.used = true;
        CString::new(self.code.as_bytes()).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn text_info(&mut self, _message: &CStr) {}

    fn error_msg(&mut self, _message: &CStr) {}
}

pub(super) fn authenticate(username: &str, code: Zeroizing<String>) -> Result<(), String> {
    let conversation = CodeConversation::new(code);
    let mut context = Context::new("shamar", Some(username), conversation).map_err(|_| {
        "Authenticator setup is missing. Ask an administrator to check Shamar.".to_owned()
    })?;
    context
        .authenticate(Flag::NONE)
        .map_err(|_| "That authenticator code was not accepted.".to_owned())?;
    context
        .acct_mgmt(Flag::NONE)
        .map_err(|_| "That profile account is not available.".to_owned())
}

pub(super) fn valid_code(code: &str) -> bool {
    (6..=12).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
}
