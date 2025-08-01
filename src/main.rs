use std::io::{self, Write, Cursor};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::collections::HashMap;
use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand};
use console::{style, Term};
use rodio::{Decoder, OutputStream, Sink};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
// Rust based music player with YouTube streaming so bajaoooo bc ganne !!!!!!!!!!!!!!!!!!!!!!!
#[derive(Parser)]
#[command(name = "cli-song")]
#[command(about = "A CLI music player with YouTube streaming")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    Search { query: String },
    Play { query: String },
    CreatePlaylist { name: String },
    AddToPlaylist { playlist_name: String },
    ListPlaylists,
    ViewPlaylist { name: String },
    PlayPlaylist { name: String },
    Current,
    Pause,
    Stop,
    ClearCache,
    Interactive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Song {
    id: String,
    title: String,
    artist: String,
    duration: String,
    url: String,
    stream_url: Option<String>,
    cached_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)] // we create #derive(Debug, Clone, Serialize, Deserialize) to make the struct serializable and deserializable , what it means so it means that the struct can be converted to a JSON string and back to a struct 
struct Playlist {
    id: String,
    name: String,
    songs: Vec<String>, // Song IDs
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SearchCache {
    query: String,
    results: Vec<Song>,
    cached_at: String,
}

// Update the MusicPlayer struct (around line 60):
struct MusicPlayer {
    db: Arc<Mutex<Connection>>, // Arc is a reference counter pointer to the connection , Mutex is a thread safe mutex to prevent race conditions , more about arc is it is like a shared pointer to the connection which 
    current_song: Arc<Mutex<Option<Song>>>,
    sink: Arc<Mutex<Option<Sink>>>,
    _stream: Arc<Mutex<Option<OutputStream>>>,
    is_playing: Arc<Mutex<bool>>,
    is_paused: Arc<Mutex<bool>>,
    search_cache: Arc<Mutex<HashMap<String, SearchCache>>>,
    stream_cache: Arc<Mutex<HashMap<String, (String, String)>>>,
    current_process: Arc<Mutex<Option<std::process::Child>>>,
}

impl MusicPlayer {
    fn new() -> Result<Self> {
        let db_path = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".cli-song")
            .join("songs.db");
        
        std::fs::create_dir_all(db_path.parent().unwrap())?;
        
        let conn = Connection::open(db_path)?;
        
        // Initialize database tables
        conn.execute(
            "CREATE TABLE IF NOT EXISTS songs (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                duration TEXT NOT NULL,
                url TEXT NOT NULL,
                stream_url TEXT,
                cached_at TEXT
            )",
            [],
        )?;
        
        conn.execute(
            "CREATE TABLE IF NOT EXISTS playlists (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL
            )",
            [],
        )?;
        
        conn.execute(
            "CREATE TABLE IF NOT EXISTS playlist_songs (
                playlist_id TEXT,
                song_id TEXT,
                position INTEGER,
                FOREIGN KEY(playlist_id) REFERENCES playlists(id),
                FOREIGN KEY(song_id) REFERENCES songs(id)
            )",
            [],
        )?;

        // New cache tables
        conn.execute(
            "CREATE TABLE IF NOT EXISTS search_cache (
                query TEXT PRIMARY KEY,
                results TEXT NOT NULL,
                cached_at TEXT NOT NULL
            )",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS stream_cache (
                song_id TEXT PRIMARY KEY,
                stream_url TEXT NOT NULL,
                cached_at TEXT NOT NULL
            )",
            [],
        )?;
        // In the new() method, update the MusicPlayer creation (around line 140):
        let player = MusicPlayer {
            db: Arc::new(Mutex::new(conn)),
            current_song: Arc::new(Mutex::new(None)),
            sink: Arc::new(Mutex::new(None)),
            _stream: Arc::new(Mutex::new(None)),
            is_playing: Arc::new(Mutex::new(false)),
            is_paused: Arc::new(Mutex::new(false)),
            search_cache: Arc::new(Mutex::new(HashMap::new())),
            stream_cache: Arc::new(Mutex::new(HashMap::new())),
            current_process: Arc::new(Mutex::new(None)),
        };

        // Migrate existing database
        player.migrate_database()?;
        
        // Load cache from database
        player.load_cache_from_db()?;

        Ok(player)
    }



        
    async fn try_playback_methods(&self, song: &Song) -> Result<()> {
        // Method 1: Try mpv first
        if Command::new("mpv").arg("--version").output().is_ok() {
            println!("{}", style("🎧 Using mpv...").green());
            
            let child = Command::new("mpv")
                .args([
                    "--no-video",
                    "--really-quiet",
                    "--no-terminal",
                    &song.url
                ])
                .spawn()?;
                
            *self.current_process.lock().unwrap() = Some(child);
            println!("{}", style(format!("▶️  Now streaming: {}", song.title)).green());
            return Ok(());
        }
        
        // Method 2: Try VLC
        #[cfg(target_os = "windows")]
        if let Ok(child) = Command::new("vlc")
            .args([
                "--intf", "dummy",
                "--no-video",
                &song.url
            ])
            .spawn()
        {
            println!("{}", style("🎧 Using VLC...").green());
            *self.current_process.lock().unwrap() = Some(child);
            println!("{}", style(format!("▶️  Now streaming: {}", song.title)).green());
            return Ok(());
        }
        
        // Method 3: Windows Media Player
        #[cfg(target_os = "windows")]
        if let Ok(child) = Command::new("wmplayer")
            .arg(&song.url)
            .spawn()
        {
            println!("{}", style("🎧 Using Windows Media Player...").green());
            *self.current_process.lock().unwrap() = Some(child);
            println!("{}", style(format!("▶️  Now streaming: {}", song.title)).green());
            return Ok(());
        }
        
        Err(anyhow!("No suitable media player found"))
    }
    fn load_cache_from_db(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        
        // Load search cache
        let mut stmt = db.prepare("SELECT query, results, cached_at FROM search_cache")?;
        let cache_iter = stmt.query_map([], |row| {
            let query: String = row.get(0)?;
            let results_json: String = row.get(1)?;
            let cached_at: String = row.get(2)?;
            
            if let Ok(results) = serde_json::from_str::<Vec<Song>>(&results_json) {
                Ok(Some((query.clone(), SearchCache { query, results, cached_at })))
            } else {
                Ok(None)
            }
        })?;

        for cache_result in cache_iter {
            if let Ok(Some((query, cache))) = cache_result {
                // Only load cache that's less than 24 hours old
                if is_cache_valid(&cache.cached_at, 24 * 60 * 60) {
                    self.search_cache.lock().unwrap().insert(query, cache);
                }
            }
        }

        // Load stream cache
        let mut stmt = db.prepare("SELECT song_id, stream_url, cached_at FROM stream_cache")?;
        let stream_iter = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?; // why we put the ? after the query_map is because it returns a Result<T, E> where T is the type of the result and E is the type of the error , so we need to handle the error

        for stream_result in stream_iter {
            if let Ok((song_id, stream_url, cached_at)) = stream_result {
                // Only load cache that's less than 6 hours old (stream URLs expire faster)
                if is_cache_valid(&cached_at, 6 * 60 * 60) {
                    self.stream_cache.lock().unwrap().insert(song_id, (stream_url, cached_at));
                }
            }
        }

        println!("{}", style(format!("📦 Loaded {} search results and {} stream URLs from cache", 
            self.search_cache.lock().unwrap().len(),
            self.stream_cache.lock().unwrap().len()
        )).dim());

        Ok(())
    }

    fn save_search_cache(&self, query: &str, results: &[Song]) -> Result<()> {
        let db = self.db.lock().unwrap();
        let cached_at = chrono::Utc::now().to_rfc3339();
        let results_json = serde_json::to_string(results)?;
        
        db.execute(
            "INSERT OR REPLACE INTO search_cache (query, results, cached_at) VALUES (?1, ?2, ?3)",
            params![query, results_json, cached_at],
        )?;

        // Also store in memory cache
        let cache = SearchCache {
            query: query.to_string(),
            results: results.to_vec(),
            cached_at,
        };
        self.search_cache.lock().unwrap().insert(query.to_lowercase(), cache);

        Ok(())
    }

    fn save_stream_cache(&self, song_id: &str, stream_url: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let cached_at = chrono::Utc::now().to_rfc3339();
        
        db.execute(
            "INSERT OR REPLACE INTO stream_cache (song_id, stream_url, cached_at) VALUES (?1, ?2, ?3)",
            params![song_id, stream_url, cached_at],
        )?;

        // Also store in memory cache
        self.stream_cache.lock().unwrap().insert(song_id.to_string(), (stream_url.to_string(), cached_at));

        Ok(())
    }

    async fn search_songs(&self, query: &str) -> Result<Vec<Song>> {
        let query_lower = query.to_lowercase();
        
        // Check memory cache first
        if let Some(cached) = self.search_cache.lock().unwrap().get(&query_lower) {
            if is_cache_valid(&cached.cached_at, 24 * 60 * 60) {
                println!("{}", style("⚡ Loading from cache...").cyan());
                return Ok(cached.results.clone());
            }
        }

        println!("{}", style("🔍 Searching for songs...").cyan());
        
        // Simple yt-dlp search - much faster
        let output = Command::new("yt-dlp")
            .args([
                "--no-download",
                "--dump-json",
                "--playlist-end", "5",  // Only 5 results for speed
                &format!("ytsearch5:{}", query),
            ])
            .output()?;

        if !output.status.success() {
            return Err(anyhow!("Failed to search songs. Make sure yt-dlp is installed."));
        }

        let output_str = String::from_utf8(output.stdout)?;
        let mut songs = Vec::new();

        for line in output_str.lines() {
            if let Ok(json_data) = serde_json::from_str::<serde_json::Value>(line) {
                let song = Song {
                    id: json_data["id"].as_str().unwrap_or("").to_string(),
                    title: json_data["title"].as_str().unwrap_or("Unknown").to_string(),
                    artist: json_data["uploader"].as_str().unwrap_or("Unknown").to_string(),
                    duration: format_duration(json_data["duration"].as_f64().unwrap_or(0.0)),
                    url: json_data["webpage_url"].as_str().unwrap_or("").to_string(),
                    stream_url: None,
                    cached_at: None,
                };
                songs.push(song);
            }
        }

        // Save to cache
        self.save_search_cache(&query_lower, &songs)?;
        println!("{}", style("💾 Saved to cache").dim());

        Ok(songs)
    }

    async fn get_stream_url(&self, song: &Song) -> Result<String> {
        // Check memory cache first
        if let Some((cached_url, cached_at)) = self.stream_cache.lock().unwrap().get(&song.id) {
            if is_cache_valid(cached_at, 6 * 60 * 60) { // 6 hours for stream URLs
                println!("{}", style("⚡ Using cached stream URL...").cyan());
                return Ok(cached_url.clone());
            }
        }

        println!("{}", style("🔗 Getting stream URL...").yellow());
        
        // Get the direct audio stream URL using yt-dlp
        let output = Command::new("yt-dlp")
            .args([
                "--no-download",
                "--get-url",
                "-f", "bestaudio/best",
                &song.url,
            ])
            .output()?;

        if !output.status.success() {
            return Err(anyhow!("Failed to get stream URL"));
        }

        let stream_url = String::from_utf8(output.stdout)?.trim().to_string();
        
        // Save to cache
        self.save_stream_cache(&song.id, &stream_url)?;
        println!("{}", style("💾 Stream URL cached").dim());

        Ok(stream_url)
    }

    async fn stream_and_play(&self, song: &Song) -> Result<()> {
        // Stop current playback
        self.stop_playback();
        
        println!("{}", style(format!("🎵 Streaming: {}", song.title)).green());
        
        // Update current song
        let mut updated_song = song.clone();
        updated_song.cached_at = Some(chrono::Utc::now().to_rfc3339());
        self.save_song(&updated_song)?;
        *self.current_song.lock().unwrap() = Some(updated_song);
        
        println!("{}", style("🎧 Starting playback...").green());
        
        // Simple, working approach - just open the YouTube URL
        #[cfg(target_os = "windows")]
        {
            // This WILL work - opens YouTube in default browser
            let result = Command::new("cmd")
                .args(["/C", "start", "", &song.url])
                .status();
                
            match result {
                Ok(_) => {
                    println!("{}", style(format!("▶️  Playing in browser: {}", song.title)).green());
                    *self.is_playing.lock().unwrap() = true;
                    *self.is_paused.lock().unwrap() = false;
                    return Ok(());
                }
                Err(e) => {
                    return Err(anyhow!("Failed to open browser: {}", e));
                }
            }
        }
        
        #[cfg(target_os = "macos")]
        {
            let result = Command::new("open")
                .arg(&song.url)
                .status();
                
            match result {
                Ok(_) => {
                    println!("{}", style(format!("▶️  Playing: {}", song.title)).green());
                    *self.is_playing.lock().unwrap() = true;
                    return Ok(());
                }
                Err(e) => {
                    return Err(anyhow!("Failed to open: {}", e));
                }
            }
        }
        
        #[cfg(target_os = "linux")]
        {
            let result = Command::new("xdg-open")
                .arg(&song.url)
                .status();
                
            match result {
                Ok(_) => {
                    println!("{}", style(format!("▶️  Playing: {}", song.title)).green());
                    *self.is_playing.lock().unwrap() = true;
                    return Ok(());
                }
                Err(e) => {
                    return Err(anyhow!("Failed to open: {}", e));
                }
            }
        }
    }

    async fn try_rodio_playback(&self, stream_url: &str) -> Result<()> {
        // Create audio output stream
        let (stream, stream_handle) = OutputStream::try_default()?;
        let sink = Sink::try_new(&stream_handle)?;
        
        // Download audio data
        println!("{}", style("📡 Fetching audio stream...").yellow());
        let response = reqwest::get(stream_url).await?;
        let audio_data = response.bytes().await?;
        
        // Try to create decoder with regular method
        let cursor = Cursor::new(audio_data.to_vec());
        let source = Decoder::new(cursor)?;
        
        // Play the audio
        sink.append(source);
        sink.play();
        
        // Store the sink and stream
        *self.sink.lock().unwrap() = Some(sink);
        *self._stream.lock().unwrap() = Some(stream);
        
        Ok(())
    }

    fn clear_cache(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        
        // Clear database cache
        db.execute("DELETE FROM search_cache", [])?;
        db.execute("DELETE FROM stream_cache", [])?;
        
        // Clear memory cache
        self.search_cache.lock().unwrap().clear();
        self.stream_cache.lock().unwrap().clear();
        
        println!("{}", style("🗑️  Cache cleared successfully").green());
        Ok(())
    }

    fn list_playlists(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare(
            "SELECT p.name, COUNT(ps.song_id) as song_count 
            FROM playlists p 
            LEFT JOIN playlist_songs ps ON p.id = ps.playlist_id 
            GROUP BY p.id, p.name"
        )?;
        
        let playlist_iter = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i32>(1)?,
            ))
        })?;

        println!("\n{}", style("📋 Your Playlists:").bold());
        println!("{}", style("─".repeat(40)).dim());
        
        for playlist in playlist_iter {
            let (name, count) = playlist?;
            println!("🎵 {} ({} songs)", style(&name).cyan(), count);
        }
        
        Ok(())
    }

    fn show_cache_stats(&self) -> Result<()> {
        println!("\n{}", style("📊 Cache Statistics:").bold());
        println!("{}", style("─".repeat(40)).dim());
        println!("Search cache: {} queries", self.search_cache.lock().unwrap().len());
        println!("Stream cache: {} URLs", self.stream_cache.lock().unwrap().len());
        
        // Show cache sizes from database
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT COUNT(*) FROM search_cache")?;
        let search_count: i32 = stmt.query_row([], |row| Ok(row.get(0)?))?;
        
        let mut stmt = db.prepare("SELECT COUNT(*) FROM stream_cache")?;
        let stream_count: i32 = stmt.query_row([], |row| Ok(row.get(0)?))?;
        
        println!("Database search cache: {} entries", search_count);
        println!("Database stream cache: {} entries", stream_count);
        Ok(())
    }
    // Replace the existing pause_playback method:
    fn pause_playback(&self) {
        // For mpv, we'll need to use IPC or just show a message
        if self.current_process.lock().unwrap().is_some() {
            println!("{}", style("⚠️  Pause/Resume not supported with mpv. Use 'stop' to stop.").yellow());
            return;
        }
        
        // Original rodio pause logic for fallback
        if let Some(sink) = self.sink.lock().unwrap().as_ref() {
            if *self.is_paused.lock().unwrap() {
                sink.play();
                *self.is_paused.lock().unwrap() = false;
                println!("{}", style("▶️  Resumed").green());
            } else {
                sink.pause();
                *self.is_paused.lock().unwrap() = true;
                println!("{}", style("⏸️  Paused").yellow());
            }
        }
    }
        // Replace the existing stop_playback method:
    fn stop_playback(&self) {
        // Stop mpv process if running
        if let Some(mut process) = self.current_process.lock().unwrap().take() {
            let _ = process.kill();
            let _ = process.wait();
        }
        
        // Stop rodio sink if running
        if let Some(sink) = self.sink.lock().unwrap().take() {
            sink.stop();
        }
        
        *self._stream.lock().unwrap() = None;
        *self.is_playing.lock().unwrap() = false;
        *self.is_paused.lock().unwrap() = false;
        println!("{}", style("⏹️  Stopped").red());
    }

    fn save_song(&self, song: &Song) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT OR REPLACE INTO songs (id, title, artist, duration, url, stream_url, cached_at) 
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                song.id,
                song.title,
                song.artist,
                song.duration,
                song.url,
                song.stream_url,
                song.cached_at
            ],
        )?;
        Ok(())
    }

    fn create_playlist(&self, name: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let playlist_id = Uuid::new_v4().to_string();
        let created_at = chrono::Utc::now().to_rfc3339();
        
        db.execute(
            "INSERT INTO playlists (id, name, created_at) VALUES (?1, ?2, ?3)",
            params![playlist_id, name, created_at],
        )?;
        
        println!("{}", style(format!("✅ Created playlist: {}", name)).green());
        Ok(())
    }

    fn add_to_playlist(&self, playlist_name: &str) -> Result<()> {
        let current_song = self.current_song.lock().unwrap();
        let song = current_song.as_ref().ok_or_else(|| anyhow!("No song is currently playing"))?;
        
        let db = self.db.lock().unwrap();
        
        // Get playlist ID
        let mut stmt = db.prepare("SELECT id FROM playlists WHERE name = ?1")?;
        let playlist_id: String = stmt.query_row(params![playlist_name], |row| {
            Ok(row.get(0)?)
        })?;
        
        // Get next position
        let mut stmt = db.prepare("SELECT COALESCE(MAX(position), 0) + 1 FROM playlist_songs WHERE playlist_id = ?1")?;
        let position: i32 = stmt.query_row(params![playlist_id], |row| {
            Ok(row.get(0)?)
        })?;
        
        // Add song to playlist
        db.execute(
            "INSERT INTO playlist_songs (playlist_id, song_id, position) VALUES (?1, ?2, ?3)",
            params![playlist_id, song.id, position],
        )?;
        
        println!("{}", style(format!("✅ Added '{}' to playlist '{}'", song.title, playlist_name)).green());
        Ok(())
    }

    fn view_playlist_songs(&self, playlist_name: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        
        // Get playlist songs with details
        let mut stmt = db.prepare(
            "SELECT s.title, s.artist, s.duration 
             FROM songs s 
             JOIN playlist_songs ps ON s.id = ps.song_id 
             JOIN playlists p ON ps.playlist_id = p.id 
             WHERE p.name = ?1 
             ORDER BY ps.position"
        )?;
        
        let song_iter = stmt.query_map(params![playlist_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        println!("\n{}", style(format!("📋 Playlist: {}", playlist_name)).bold());
        println!("{}", style("─".repeat(60)).dim());
        
        let mut count = 0;
        for (i, song_result) in song_iter.enumerate() {
            let (title, artist, duration) = song_result?;
            println!("{}. {} - {} ({})", 
                i + 1, 
                style(&title).cyan(),
                style(&artist).yellow(),
                duration
            );
            count += 1;
        }
        
        if count == 0 {
            println!("{}", style("No songs in this playlist yet!").dim());
        } else {
            println!("\n{}", style(format!("Total: {} songs", count)).green());
        }
        
        Ok(())
    }

    async fn play_playlist(&self, playlist_name: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        
        // Get playlist songs
        let mut stmt = db.prepare(
            "SELECT s.* FROM songs s 
             JOIN playlist_songs ps ON s.id = ps.song_id 
             JOIN playlists p ON ps.playlist_id = p.id 
             WHERE p.name = ?1 
             ORDER BY ps.position"
        )?;
        
        let song_iter = stmt.query_map(params![playlist_name], |row| {
            Ok(Song {
                id: row.get(0)?,
                title: row.get(1)?,
                artist: row.get(2)?,
                duration: row.get(3)?,
                url: row.get(4)?,
                stream_url: row.get(5)?,
                cached_at: row.get(6)?,
            })
        })?;

        let songs: Result<Vec<Song>, _> = song_iter.collect();
        let songs = songs?;
        
        if songs.is_empty() {
            println!("{}", style(format!("Playlist '{}' is empty or doesn't exist", playlist_name)).red());
            return Ok(());
        }
        
        println!("{}", style(format!("🎵 Playing playlist: {} ({} songs)", playlist_name, songs.len())).green());
        
        // Show all songs in playlist
        for (i, song) in songs.iter().enumerate() {
            println!("{}. {} - {}", i + 1, style(&song.title).cyan(), style(&song.artist).yellow());
        }
        
        println!("\n{}", style("Select which song to play:").bold());
        print!("Enter song number (1-{}): ", songs.len());
        io::stdout().flush()?;
        
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        
        if let Ok(choice) = input.trim().parse::<usize>() {
            if choice > 0 && choice <= songs.len() {
                let selected_song = &songs[choice - 1];
                self.stream_and_play(selected_song).await?;
            } else {
                println!("Invalid choice!");
            }
        } else {
            // If no valid input, just play the first song
            if let Some(first_song) = songs.first() {
                self.stream_and_play(first_song).await?;
            }
        }
        
        Ok(())
    }

    fn show_current(&self) -> Result<()> {
        let current_song = self.current_song.lock().unwrap();
        let is_playing = *self.is_playing.lock().unwrap();
        let is_paused = *self.is_paused.lock().unwrap();
        
        match current_song.as_ref() {
            Some(song) => {
                println!("\n{}", style("🎵 Current Song:").bold());
                println!("{}", style("─".repeat(40)).dim());
                println!("Title: {}", style(&song.title).cyan());
                println!("Artist: {}", style(&song.artist).yellow());
                println!("Duration: {}", song.duration);
                let status = if is_playing && !is_paused {
                    style("▶️  Streaming").green()
                } else if is_paused {
                    style("⏸️  Paused").yellow()
                } else {
                    style("⏹️  Stopped").red()
                };
                println!("Status: {}", status);
                
                // Show if cached
                if song.cached_at.is_some() {
                    println!("Source: {}", style("💾 Cached").green());
                }
            }
            None => {
                println!("{}", style("No song is currently selected").dim());
            }
        }
        Ok(())
    }

    async fn interactive_mode(&self) -> Result<()> {
        let term = Term::stdout();
        
        loop {
            term.clear_screen()?;
            println!("{}", style("🎵 CLI Song Player - Streaming Mode").bold());
            println!("{}", style("─".repeat(50)).dim());
            println!();
            
            self.show_current()?;
            
            println!("\n{}", style("Commands:").bold());
            println!("  {} - Search and stream songs", style("s").green());
            println!("  {} - Pause/Resume", style("space").green());
            println!("  {} - Stop playback", style("stop").green());
            println!("  {} - Create playlist", style("p").green());
            println!("  {} - Add current song to playlist", style("a").green());
            println!("  {} - List playlists", style("l").green());
            println!("  {} - View playlist songs", style("v").green());
            println!("  {} - Play playlist", style("pl").green());
            println!("  {} - Show cache stats", style("cache").blue());
            println!("  {} - Clear cache", style("clear").red());
            println!("  {} - Quit", style("q").red());
            
            print!("\n> ");
            io::stdout().flush()?;
            
            let mut input = String::new();
            io::stdin().read_line(&mut input)?;
            let input = input.trim();
            
            match input {
                "s" => {
                    print!("Enter search query: ");
                    io::stdout().flush()?;
                    let mut query = String::new();
                    io::stdin().read_line(&mut query)?;
                    let query = query.trim();
                    
                    if !query.is_empty() {
                        match self.search_songs(query).await {
                            Ok(songs) => {
                                if songs.is_empty() {
                                    println!("No songs found!");
                                } else {
                                    println!("\n{}", style("🔍 Search Results:").bold());
                                    for (i, song) in songs.iter().enumerate() {
                                        println!("{}. {} - {} ({})", 
                                            i + 1, 
                                            style(&song.title).cyan(),
                                            style(&song.artist).yellow(),
                                            song.duration
                                        );
                                    }
                                    
                                    print!("\nSelect song (1-{}): ", songs.len());
                                    io::stdout().flush()?;
                                    let mut selection = String::new();
                                    io::stdin().read_line(&mut selection)?;
                                    
                                    if let Ok(idx) = selection.trim().parse::<usize>() {
                                        if idx > 0 && idx <= songs.len() {
                                            if let Err(e) = self.stream_and_play(&songs[idx - 1]).await {
                                                println!("Error streaming song: {}", e);
                                            }
                                        }
                                    }
                                }
                            }
                            Err(e) => println!("Search error: {}", e),
                        }
                    }
                }
                "space" | " " => {
                    self.pause_playback();
                }
                "stop" => {
                    self.stop_playback();
                }
                "p" => {
                    print!("Enter playlist name: ");
                    io::stdout().flush()?;
                    let mut name = String::new();
                    io::stdin().read_line(&mut name)?;
                    let name = name.trim();
                    
                    if !name.is_empty() {
                        if let Err(e) = self.create_playlist(name) {
                            println!("Error creating playlist: {}", e);
                        }
                    }
                }
                "a" => {
                    print!("Enter playlist name: ");
                    io::stdout().flush()?;
                    let mut name = String::new();
                    io::stdin().read_line(&mut name)?;
                    let name = name.trim();
                    
                    if !name.is_empty() {
                        if let Err(e) = self.add_to_playlist(name) {
                            println!("Error adding to playlist: {}", e);
                        }
                    }
                }
                "l" => {
                    if let Err(e) = self.list_playlists() {
                        println!("Error listing playlists: {}", e);
                    }
                }
                "pl" => {
                    print!("Enter playlist name to play: ");
                    io::stdout().flush()?;
                    let mut name = String::new();
                    io::stdin().read_line(&mut name)?;
                    let name = name.trim();
                    
                    if !name.is_empty() {
                        if let Err(e) = self.play_playlist(name).await {
                            println!("Error playing playlist: {}", e);
                        }
                    }
                }
                "v" => {
                    print!("Enter playlist name to view: ");
                    io::stdout().flush()?;
                    let mut name = String::new();
                    io::stdin().read_line(&mut name)?;
                    let name = name.trim();
                    
                    if !name.is_empty() {
                        if let Err(e) = self.view_playlist_songs(name) {
                            println!("Error viewing playlist: {}", e);
                        }
                    }
                }
                "cache" => {
                    if let Err(e) = self.show_cache_stats() {
                        println!("Error showing cache stats: {}", e);
                    }
                }
                "clear" => {
                    if let Err(e) = self.clear_cache() {
                        println!("Error clearing cache: {}", e);
                    }
                }
                "q" => break,
                _ => {
                    println!("Invalid command!");
                }
            }
            
            println!("\nPress Enter to continue...");
            let mut _pause = String::new();
            io::stdin().read_line(&mut _pause)?;
        }
        
        Ok(())
    }

    fn migrate_database(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        
        // Add missing columns to existing tables
        let _ = db.execute("ALTER TABLE songs ADD COLUMN stream_url TEXT", []);
        let _ = db.execute("ALTER TABLE songs ADD COLUMN cached_at TEXT", []);
        
        Ok(())
    }

    async fn ensure_mpv_installed(&self) -> Result<PathBuf> {
        // Check if mpv is already available in PATH
        if Command::new("mpv").arg("--version").output().is_ok() {
            return Ok(PathBuf::from("mpv"));
        }
        
        #[cfg(target_os = "windows")]
        {
            println!("{}", style("⚠️  Please install mpv manually:").red());
            println!("1. Download from: https://mpv.io/installation/");
            println!("2. Add mpv to your PATH");
            println!("3. Restart the application");
            return Err(anyhow!("mpv not found. Please install mpv."));
        }
        
        #[cfg(not(target_os = "windows"))]
        {
            println!("{}", style("⚠️  mpv not found. Please install:").red());
            println!("Ubuntu/Debian: sudo apt install mpv");
            println!("macOS: brew install mpv");
            println!("Fedora: sudo dnf install mpv");
            Err(anyhow!("mpv not found. Please install mpv."))
        }
    }
}


fn is_cache_valid(cached_at: &str, max_age_seconds: i64) -> bool {
    if let Ok(cached_time) = chrono::DateTime::parse_from_rfc3339(cached_at) {
        let now = chrono::Utc::now();
        let age = now.signed_duration_since(cached_time.with_timezone(&chrono::Utc));
        age.num_seconds() < max_age_seconds
    } else {
        false
    }
}

fn format_duration(seconds: f64) -> String {
    let minutes = (seconds / 60.0) as u32;
    let seconds = (seconds % 60.0) as u32;
    format!("{}:{:02}", minutes, seconds)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let player = MusicPlayer::new()?;
    
    match cli.command {
        Some(Commands::Search { query }) => {
            let songs = player.search_songs(&query).await?;
            if songs.is_empty() {
                println!("No songs found for: {}", query);
            } else {
                println!("\n{}", style("🔍 Search Results:").bold());
                println!("{}", style("─".repeat(50)).dim());
                for (i, song) in songs.iter().enumerate() {
                    println!("{}. {} - {} ({})", 
                        i + 1, 
                        style(&song.title).cyan(),
                        style(&song.artist).yellow(),
                        song.duration
                    );
                }
            }
        }
        Some(Commands::Play { query }) => {
            let songs = player.search_songs(&query).await?;
            if let Some(song) = songs.first() {
                player.stream_and_play(song).await?;
                
                // Keep the program running to continue playback
                println!("Press Enter to stop...");
                let mut _input = String::new();
                io::stdin().read_line(&mut _input)?;
                player.stop_playback();
            } else {
                println!("No songs found for: {}", query);
            }
        }
        Some(Commands::CreatePlaylist { name }) => {
            player.create_playlist(&name)?;
        }
        Some(Commands::AddToPlaylist { playlist_name }) => {
            player.add_to_playlist(&playlist_name)?;
        }
        Some(Commands::ListPlaylists) => {
            player.list_playlists()?;
        }
        Some(Commands::PlayPlaylist { name }) => {
            player.play_playlist(&name).await?;
            
            // Keep the program running to continue playback
            println!("Press Enter to stop...");
            let mut _input = String::new();
            io::stdin().read_line(&mut _input)?;
            player.stop_playback();
        }
        Some(Commands::Current) => {
            player.show_current()?;
        }
        Some(Commands::Pause) => {
            player.pause_playback();
        }
        Some(Commands::Stop) => {
            player.stop_playback();
        }
        Some(Commands::ClearCache) => {
            player.clear_cache()?;
        }
        Some(Commands::Interactive) => {
            player.interactive_mode().await?;
        }
        Some(Commands::ViewPlaylist { name }) => {
            player.view_playlist_songs(&name)?;
        }
        None => {
            player.interactive_mode().await?;
        }
    }
    
    Ok(())
}