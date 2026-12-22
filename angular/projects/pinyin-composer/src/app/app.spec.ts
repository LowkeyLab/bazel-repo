import { Component } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';

import { App } from './app';

@Component({ template: 'Editor ready' })
class EditorStub {}

it('renders the active route in the composer shell', async () => {
  TestBed.configureTestingModule({
    providers: [provideRouter([{ path: '', component: EditorStub }])],
  });
  const fixture = TestBed.createComponent(App);
  fixture.detectChanges();
  await TestBed.inject(Router).navigateByUrl('/');
  fixture.detectChanges();
  expect(fixture.nativeElement.textContent).toContain('Editor ready');
});
