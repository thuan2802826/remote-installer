use remote_common::{append_trailer, read_trailer, Trailer};
use std::{
    env,
    fs,
    io::{self, Read},
    process,
};

fn usage() -> ! {
    eprintln!("usage: remote-pack append <base.exe> <out.exe> <username> <expiresAtUnix>");
    eprintln!("       remote-pack verify <exe>");
    process::exit(2);
}

fn main() {
    let args: Vec<String> = env::args().collect();

    match args.get(1).map(String::as_str) {
        Some("append") if args.len() == 6 => {
            let expires_at = match args[5].parse::<i64>() {
                Ok(value) => value,
                Err(_) => {
                    eprintln!("invalid expiresAtUnix");
                    process::exit(2);
                }
            };

            let mut token = String::new();
            if io::stdin().read_to_string(&mut token).is_err() {
                eprintln!("failed to read token");
                process::exit(1);
            }
            let token = token.trim();
            if token.is_empty() {
                eprintln!("empty token");
                process::exit(2);
            }

            let input_size = match fs::metadata(&args[2]) {
                Ok(metadata) => metadata.len(),
                Err(error) => {
                    eprintln!("{}", error);
                    process::exit(1);
                }
            };

            let trailer = Trailer {
                token: token.to_owned(),
                username: args[4].clone(),
                expires_at,
            };

            if let Err(error) = append_trailer(args[2].as_ref(), args[3].as_ref(), &trailer) {
                eprintln!("{}", error);
                process::exit(1);
            }

            let output_size = match fs::metadata(&args[3]) {
                Ok(metadata) => metadata.len(),
                Err(error) => {
                    eprintln!("{}", error);
                    process::exit(1);
                }
            };

            println!("ok input_size={} output_size={}", input_size, output_size);
        }
        Some("verify") if args.len() == 3 => match read_trailer(args[2].as_ref()) {
            Some(trailer) => println!(
                "username={} expiresAt={} token_len={}",
                trailer.username,
                trailer.expires_at,
                trailer.token.len()
            ),
            None => {
                eprintln!("invalid trailer");
                process::exit(1);
            }
        },
        _ => usage(),
    }
}
