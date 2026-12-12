({styles, missing}) => {
    for (const [index, test] of styles.entries()) {
        const span = document.createElement("span")
        span.id = `font-${index}`
        span.lang = test.lang
        span.style.font = test.font
        span.textContent = test.text
        document.body.append(span)
    }
    document.body.getBoundingClientRect()

    const canvas = document.createElement("canvas")
    canvas.width = canvas.height = 64
    const ctx = canvas.getContext("2d", {willReadFrequently: true})
    ctx.font = '32px "Noto Sans"'
    function draw(text) {
        ctx.clearRect(0, 0, 64, 64)
        ctx.fillText(text, 4, 48)
        return [ctx.measureText(text).width, ctx.getImageData(0, 0, 64, 64).data]
    }
    function equal([width, rgba], [otherWidth, otherRgba]) {
        return width === otherWidth && rgba.every((value, index) => value === otherRgba[index])
    }
    const reference = draw("\u{10ffff}")
    const supported = draw("A")
    return {
        visible: reference[1].some(value => value !== 0),
        distinguishesLatin: !equal(reference, supported),
        missing: missing.map(text => equal(reference, draw(text))),
    }
}
