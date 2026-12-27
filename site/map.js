// Sample sizes in GB. Each row fills a proportional slice of the map.
const folders = [
  ['DCIM', 20, 'Camera', 'Screenshots', 'Edited'],
  ['Movies', 10, 'Clips', 'Exports', 'Trailers'],
  ['Download', 8, 'Archives', 'PDFs', 'Other'],
  ['Music', 6, 'Albums', 'Podcasts', 'Tracks'],
  ['Pictures', 4, 'Photos', 'Wallpapers', 'Saved'],
  ['Docs', 2, 'Work', 'Notes', 'Scans'],
];
const tiles = document.querySelector('#tiles');
const back = document.querySelector('#back');
const hint = document.querySelector('#hint');

let selectedIndex;

function draw(folder) {
  const [name, total, ...children] = folder || ['', 50];
  back.disabled = !folder;
  document.querySelector('#folder').textContent = folder ? ' / ' + name : '';
  document.querySelector('#size').textContent = total + ' GB';
  hint.textContent = folder ? 'Select Phone to return to all folders.' : 'Choose a folder to see what’s inside.';
  tiles.replaceChildren();
  tiles.classList.toggle('nested', Boolean(folder));
  const entries = folder ? children.map((label, i) => [label, total * [0.6, 0.25, 0.15][i]]) : folders;
  entries.forEach(([label, size], index) => {
    const tile = document.createElement(folder ? 'div' : 'button');
    const amount = document.createElement('small');
    amount.textContent = Number(size.toFixed(2)) + ' GB';
    tile.append(label, amount);
    if (!folder) tile.onclick = () => { selectedIndex = index; draw(folders[index]); back.focus(); };
    tiles.append(tile);
  });
}
back.onclick = () => {
  draw();
  tiles.children[selectedIndex].focus();
};
draw();
