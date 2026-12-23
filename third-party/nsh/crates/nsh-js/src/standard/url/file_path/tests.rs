use super::file_url_to_path;

fn windows(input: &str) -> Result<String, &'static str> {
    file_url_to_path(input, true)
}

fn posix(input: &str) -> Result<String, &'static str> {
    file_url_to_path(input, false)
}

#[test]
fn windows_drive_paths_drop_the_leading_slash_and_decode() {
    assert_eq!(windows("file:///C:/a%20b").unwrap(), r"C:\a b");
    assert_eq!(windows("file:///C:/path/").unwrap(), r"C:\path\");
    assert_eq!(
        windows("file:///D:/My%20Docs/%E4%B8%AD%E6%96%87.png").unwrap(),
        r"D:\My Docs\中文.png"
    );
    assert_eq!(windows("file:///c:/x").unwrap(), r"c:\x");
}

#[test]
fn windows_hosts_become_unc_paths() {
    assert_eq!(
        windows("file://server/share/a%20b").unwrap(),
        r"\\server\share\a b"
    );
    assert_eq!(windows("file://localhost/C:/a").unwrap(), r"C:\a");
}

#[test]
fn windows_rejects_relative_paths_and_encoded_separators() {
    assert!(windows("file:///hello").is_err());
    assert!(windows("file:///C:/a%2Fb").is_err());
    assert!(windows("file:///C:/a%5Cb").is_err());
}

#[test]
fn posix_paths_decode_like_node() {
    assert_eq!(posix("file:///hello%20world").unwrap(), "/hello world");
    assert_eq!(posix("file:///你好.txt").unwrap(), "/你好.txt");
    assert_eq!(
        posix("file:///%E4%BD%A0%E5%A5%BD.txt").unwrap(),
        "/你好.txt"
    );
    assert_eq!(posix("file:///a%25b").unwrap(), "/a%b");
    assert_eq!(posix("file://localhost/etc/x").unwrap(), "/etc/x");
    assert_eq!(posix("file:///C:/a").unwrap(), "/C:/a");
}

#[test]
fn posix_rejects_hosts_encoded_slashes_and_other_schemes() {
    assert!(posix("file://server/share").is_err());
    assert!(posix("file:///a%2fb").is_err());
    assert!(posix("https://example.com/a").is_err());
    assert!(posix("not a url").is_err());
}
